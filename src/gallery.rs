use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap, VecDeque},
    fmt, fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::SystemTime,
};

use anyhow::{Context, Result, ensure};
use gtk::{gdk, gio, glib, pango, prelude::*};
use tokio::sync::Semaphore;

use crate::{
    config::{self, BackgroundColor, Config, GalleryConfig, Scale},
    picker,
    session::{self, Session},
    wallpaper,
};

const MAX_DIRECTORY_ENTRIES: usize = 20_000;
const APPLICATION_ID: &str = "io.github.washkinazy.Deskpaper";
const THUMBNAIL_WIDTH: i32 = 216;
const THUMBNAIL_HEIGHT: i32 = 122;
const THUMBNAIL_CACHE_SIZE: usize = 192;

#[derive(Clone, Debug)]
struct Wallpaper {
    path: PathBuf,
    name: String,
    search_name: String,
    modified: Option<SystemTime>,
}

struct Library {
    folder: PathBuf,
    files: Vec<Wallpaper>,
    warning: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Sort {
    #[default]
    Name,
    ReverseName,
    Newest,
    Oldest,
}

impl Sort {
    const ALL: [Self; 4] = [Self::Name, Self::ReverseName, Self::Newest, Self::Oldest];
}

impl fmt::Display for Sort {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Name => "Name A–Z",
            Self::ReverseName => "Name Z–A",
            Self::Newest => "Newest first",
            Self::Oldest => "Oldest first",
        })
    }
}

struct Gallery {
    preferences: PathBuf,
    folder: Option<PathBuf>,
    include_subfolders: bool,
    current: Config,
    draft: Config,
    files: Vec<Wallpaper>,
    choosing_folder: bool,
    scanning: bool,
    applying: bool,
    config_error: Option<String>,
    status: Option<String>,
}

impl Gallery {
    fn open(path: &Path) -> Self {
        let preferences = path.with_file_name("gallery.toml");
        let wallpaper = config::load_selection(path);
        let gallery = config::load::<GalleryConfig>(&preferences);
        let config_error = wallpaper.as_ref().err().map(|error| {
            eprintln!("deskpaper: open wallpaper settings: {error:#}");
            error.to_string()
        });
        let status = gallery.as_ref().err().map(|error| {
            eprintln!("deskpaper: open gallery preferences: {error:#}");
            format!(
                "Could not load gallery preferences from {}.",
                preferences.display()
            )
        });
        let current = wallpaper.unwrap_or_default();
        let gallery = gallery.unwrap_or_default();
        let folder = gallery.folder.or_else(|| {
            current
                .wallpaper
                .as_deref()
                .or_else(|| {
                    current
                        .outputs
                        .values()
                        .find_map(|settings| settings.wallpaper.as_deref())
                })
                .and_then(Path::parent)
                .map(Path::to_path_buf)
        });
        Self {
            preferences,
            folder,
            include_subfolders: gallery.include_subfolders,
            draft: current.clone(),
            current,
            files: Vec::new(),
            choosing_folder: false,
            scanning: false,
            applying: false,
            config_error,
            status,
        }
    }
}

#[derive(Default)]
struct ThumbnailCache {
    images: HashMap<PathBuf, Option<gdk::Texture>>,
    order: VecDeque<PathBuf>,
}

impl ThumbnailCache {
    fn insert(&mut self, path: PathBuf, image: Option<gdk::Texture>) {
        if self.images.insert(path.clone(), image).is_some() {
            return;
        }
        self.order.push_back(path);
        if self.order.len() > THUMBNAIL_CACHE_SIZE
            && let Some(oldest) = self.order.pop_front()
        {
            self.images.remove(&oldest);
        }
    }
}

struct Thumbnails {
    runtime: tokio::runtime::Handle,
    workers: Arc<Semaphore>,
    cache: RefCell<ThumbnailCache>,
    jobs: RefCell<HashMap<gtk::ListItem, glib::JoinHandle<()>>>,
    revision: Cell<usize>,
}

impl Thumbnails {
    fn new(runtime: tokio::runtime::Handle) -> Rc<Self> {
        Rc::new(Self {
            runtime,
            // Each thumbnail can require decoding a full-size wallpaper.
            workers: Arc::new(Semaphore::new(1)),
            cache: RefCell::default(),
            jobs: RefCell::default(),
            revision: Cell::default(),
        })
    }

    fn clear(&self) {
        self.revision.set(self.revision.get().wrapping_add(1));
        *self.cache.borrow_mut() = ThumbnailCache::default();
    }

    fn factory(self: &Rc<Self>) -> gtk::SignalListItemFactory {
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, object| {
            let Some(item) = object.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let picture = gtk::Picture::builder()
                .width_request(THUMBNAIL_WIDTH)
                .height_request(THUMBNAIL_HEIGHT)
                .content_fit(gtk::ContentFit::Cover)
                .build();
            let preview = gtk::Overlay::new();
            preview.set_child(Some(&picture));
            let placeholder = gtk::Label::new(Some("Loading…"));
            placeholder.set_halign(gtk::Align::Center);
            placeholder.set_valign(gtk::Align::Center);
            preview.add_overlay(&placeholder);
            let name = gtk::Label::builder()
                .ellipsize(pango::EllipsizeMode::End)
                .xalign(0.0)
                .build();
            let tile = gtk::Box::new(gtk::Orientation::Vertical, 4);
            margins(&tile, 4);
            tile.append(&preview);
            tile.append(&name);
            // A tile button gives mouse users one-click activation without
            // GTK's single-click grid mode, which also selects on hover.
            let button = gtk::Button::builder().child(&tile).focusable(false).build();
            button.add_css_class("flat");
            let item_ref = item.downgrade();
            button.connect_clicked(move |button| {
                if let Some(item) = item_ref.upgrade()
                    && item.position() != gtk::INVALID_LIST_POSITION
                {
                    let _ = button
                        .activate_action("list.activate-item", Some(&item.position().to_variant()));
                }
            });
            item.set_child(Some(&button));
        });
        let thumbnails = self.clone();
        factory.connect_bind(move |_, object| {
            let Some(item) = object.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            thumbnails.bind(item);
        });
        let thumbnails = self.clone();
        factory.connect_unbind(move |_, object| {
            if let Some(item) = object.downcast_ref::<gtk::ListItem>() {
                thumbnails.cancel(item);
            }
        });
        factory
    }

    fn cancel(&self, item: &gtk::ListItem) {
        if let Some(job) = self.jobs.borrow_mut().remove(item) {
            job.abort();
        }
    }

    fn bind(self: &Rc<Self>, item: &gtk::ListItem) {
        self.cancel(item);
        let Some(model) = item.item().and_downcast::<glib::BoxedAnyObject>() else {
            return;
        };
        let Some(button) = item.child().and_downcast::<gtk::Button>() else {
            return;
        };
        let Some(tile) = button.child().and_downcast::<gtk::Box>() else {
            return;
        };
        let Some(preview) = tile.first_child().and_downcast::<gtk::Overlay>() else {
            return;
        };
        let Some(picture) = preview.child().and_downcast::<gtk::Picture>() else {
            return;
        };
        let Some(placeholder) = preview.last_child().and_downcast::<gtk::Label>() else {
            return;
        };
        let Some(name) = tile.last_child().and_downcast::<gtk::Label>() else {
            return;
        };
        let file = model.borrow::<Wallpaper>();
        name.set_label(&file.name);
        button.set_tooltip_text(Some(&file.name));
        button.update_property(&[gtk::accessible::Property::Label(&file.name)]);
        let path = file.path.clone();
        drop(file);
        if let Some(image) = self.cache.borrow().images.get(&path) {
            show_preview(&picture, &placeholder, image.as_ref());
            return;
        }
        picture.set_paintable(gdk::Paintable::NONE);
        placeholder.set_label("Loading…");
        placeholder.set_visible(true);

        let revision = self.revision.get();
        let item_ref = item.downgrade();
        let thumbnails = Rc::downgrade(self);
        let workers = self.workers.clone();
        let runtime = self.runtime.clone();
        let job = glib::MainContext::default().spawn_local(async move {
            let Ok(permit) = workers.acquire_owned().await else {
                return;
            };
            let file = path.clone();
            let preview = runtime
                .spawn_blocking(move || {
                    let _permit = permit;
                    let source = wallpaper::load(&file).ok()?;
                    wallpaper::fill(&source, THUMBNAIL_WIDTH as u32, THUMBNAIL_HEIGHT as u32)
                        .ok()
                        .map(image::RgbaImage::into_raw)
                })
                .await
                .ok()
                .flatten();
            let (Some(thumbnails), Some(item)) = (thumbnails.upgrade(), item_ref.upgrade()) else {
                return;
            };
            thumbnails.jobs.borrow_mut().remove(&item);
            // GTK can recycle the cell while a worker decodes the old wallpaper.
            if thumbnails.revision.get() != revision
                || item.item().as_ref() != Some(model.upcast_ref())
            {
                return;
            }
            let texture = preview.map(|bytes| {
                gdk::MemoryTexture::new(
                    THUMBNAIL_WIDTH,
                    THUMBNAIL_HEIGHT,
                    gdk::MemoryFormat::R8g8b8a8,
                    &glib::Bytes::from_owned(bytes),
                    THUMBNAIL_WIDTH as usize * 4,
                )
                .upcast::<gdk::Texture>()
            });
            show_preview(&picture, &placeholder, texture.as_ref());
            thumbnails.cache.borrow_mut().insert(path, texture);
        });
        self.jobs.borrow_mut().insert(item.clone(), job);
    }
}

fn show_preview(picture: &gtk::Picture, placeholder: &gtk::Label, image: Option<&gdk::Texture>) {
    picture.set_paintable(image);
    placeholder.set_label("Preview unavailable");
    placeholder.set_visible(image.is_none());
}

struct Picker {
    state: RefCell<Gallery>,
    runtime: tokio::runtime::Handle,
    thumbnails: Rc<Thumbnails>,
    model: gio::ListStore,
    selection: gtk::SingleSelection,
    updating_controls: Cell<bool>,
    grid: gtk::GridView,
    scroller: gtk::ScrolledWindow,
    empty: gtk::Label,
    search: gtk::SearchEntry,
    sort: gtk::DropDown,
    monitors: gio::ListModel,
    outputs: RefCell<Vec<String>>,
    output_labels: gtk::StringList,
    output: gtk::DropDown,
    use_default: gtk::Button,
    scale: gtk::DropDown,
    color: gtk::ColorDialogButton,
    folder: gtk::Button,
    folder_label: gtk::Label,
    subfolders: gtk::CheckButton,
    clear: gtk::Button,
    refresh: gtk::Button,
    random: gtk::Button,
    apply: gtk::Button,
    current: gtk::Label,
    status: gtk::Label,
}

pub fn run() -> Result<()> {
    glib::set_prgname(Some("deskpaper"));
    let application = gtk::Application::builder()
        .application_id(APPLICATION_ID)
        .build();
    application
        .register(gio::Cancellable::NONE)
        .context("register the Deskpaper gallery")?;
    ensure!(
        application.dbus_connection().is_some(),
        "Deskpaper needs a session D-Bus connection to open the gallery"
    );
    let _runtime = if application.is_remote() {
        None
    } else {
        Some(set_up_gallery(&application)?)
    };
    let result = application.run_with_args::<&str>(&[]);
    ensure!(
        result == glib::ExitCode::SUCCESS,
        "Deskpaper closed with {result:?}"
    );
    Ok(())
}

fn set_up_gallery(application: &gtk::Application) -> Result<tokio::runtime::Runtime> {
    let path = config::path()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .context("start Deskpaper's background workers")?;
    let display = gdk::Display::default().context("get the GTK display")?;
    gtk::Window::set_default_icon_name("deskpaper");
    let styles = gtk::CssProvider::new();
    styles.load_from_data(
        ".deskpaper-controls > button,
         .deskpaper-controls > dropdown > button,
         .deskpaper-controls > colorbutton > button {
             border-radius: 4px;
         }
         /* Keep the palette and custom editor at a common dialog size on Wayland. */
         window.colorchooser {
             min-width: 500px;
             min-height: 420px;
         }",
    );
    gtk::style_context_add_provider_for_display(
        &display,
        &styles,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let handle = runtime.handle().clone();
    application.connect_activate(move |application| {
        if let Some(window) = application.active_window() {
            window.present();
            return;
        }
        Picker::open(application, Gallery::open(&path), handle.clone());
    });
    Ok(runtime)
}

impl Picker {
    fn open(application: &gtk::Application, gallery: Gallery, runtime: tokio::runtime::Handle) {
        let window = gtk::ApplicationWindow::builder()
            .application(application)
            .title("Deskpaper")
            .default_width(1020)
            .default_height(720)
            .build();

        let thumbnails = Thumbnails::new(runtime.clone());
        let model = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::SingleSelection::new(Some(model.clone()));
        selection.set_autoselect(false);
        selection.set_can_unselect(true);
        let grid = gtk::GridView::new(Some(selection.clone()), Some(thumbnails.factory()));
        grid.set_min_columns(1);
        grid.set_max_columns(32);

        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search wallpapers")
            .hexpand(true)
            .build();
        let sort_labels = Sort::ALL.map(|sort| sort.to_string());
        let sort = gtk::DropDown::from_strings(&sort_labels.each_ref().map(String::as_str));
        let output_labels = gtk::StringList::new(&["Default"]);
        let output = gtk::DropDown::new(Some(output_labels.clone()), None::<gtk::Expression>);
        output.set_tooltip_text(Some("Choose a display or edit the default wallpaper"));
        let scale_labels = Scale::ALL.map(|scale| scale.to_string());
        let scale = gtk::DropDown::from_strings(&scale_labels.each_ref().map(String::as_str));
        let color = gtk::ColorDialogButton::new(Some(
            gtk::ColorDialog::builder()
                .title("Wallpaper background")
                .with_alpha(false)
                .modal(true)
                .build(),
        ));
        color.set_tooltip_text(Some("Choose wallpaper background"));

        let scroller = gtk::ScrolledWindow::builder()
            .child(&grid)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        let empty = gtk::Label::builder()
            .vexpand(true)
            .valign(gtk::Align::Center)
            .wrap(true)
            .build();

        let subfolders = gtk::CheckButton::with_label("Sub-folders");
        subfolders.set_active(gallery.include_subfolders);
        subfolders.set_tooltip_text(Some("Show wallpapers from immediate subfolders"));

        let ui = Rc::new(Self {
            state: RefCell::new(gallery),
            runtime,
            thumbnails,
            model,
            selection,
            updating_controls: Cell::default(),
            grid,
            scroller,
            empty,
            search,
            sort,
            monitors: gtk::prelude::WidgetExt::display(&window).monitors(),
            outputs: RefCell::default(),
            output_labels,
            output,
            use_default: gtk::Button::with_label("Use Default"),
            scale,
            color,
            folder: gtk::Button::with_label("Folder…"),
            folder_label: left_label(),
            subfolders,
            clear: gtk::Button::with_label("Clear"),
            refresh: gtk::Button::with_label("Refresh"),
            random: gtk::Button::with_label("Random"),
            apply: gtk::Button::with_label("Apply"),
            current: left_label(),
            status: left_label(),
        });
        ui.install(&window);
        ui.refresh_outputs();
        window.present();

        let folder = ui.state.borrow().folder.clone();
        if let Some(folder) = folder {
            ui.scan(folder, false);
        }
    }

    fn install(self: &Rc<Self>, window: &gtk::ApplicationWindow) {
        // The window owns the picker state. Child signal handlers only borrow
        // it weakly so closing the window also releases the gallery model.
        let ui = self.clone();
        window.connect_destroy(move |_| {
            for (_, job) in ui.thumbnails.jobs.borrow_mut().drain() {
                job.abort();
            }
        });

        let toolbar = controls_row();
        toolbar.append(&self.folder);
        toolbar.append(&self.search);
        toolbar.append(&self.clear);
        toolbar.append(&self.sort);

        let library = controls_row();
        self.folder_label.set_hexpand(true);
        library.append(&self.folder_label);
        library.append(&self.subfolders);
        library.append(&self.refresh);
        library.append(&self.random);

        let appearance = controls_row();
        let scale_label = gtk::Label::new(Some("Scaling"));
        let color_label = gtk::Label::new(Some("Background"));
        appearance.append(&gtk::Label::new(Some("Display")));
        appearance.append(&self.output);
        appearance.append(&scale_label);
        appearance.append(&self.scale);
        appearance.append(&color_label);
        appearance.append(&self.color);
        appearance.append(&self.use_default);
        self.apply.add_css_class("suggested-action");
        self.apply
            .set_tooltip_text(Some("Apply pending changes for all displays"));

        let footer = controls_row();
        self.current.set_hexpand(true);
        footer.append(&self.current);
        footer.append(&self.apply);
        self.status.set_wrap(true);
        self.status.set_ellipsize(pango::EllipsizeMode::None);

        let contents = gtk::Box::new(gtk::Orientation::Vertical, 8);
        margins(&contents, 12);
        contents.append(&toolbar);
        contents.append(&library);
        contents.append(&self.empty);
        contents.append(&self.scroller);
        contents.append(&appearance);
        contents.append(&footer);
        contents.append(&self.status);
        window.set_child(Some(&contents));

        let ui = Rc::downgrade(self);
        self.folder.connect_clicked(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.choose_folder();
            }
        });
        let ui = Rc::downgrade(self);
        self.subfolders.connect_toggled(move |subfolders| {
            if let Some(ui) = ui.upgrade() {
                let folder = {
                    let state = ui.state.borrow();
                    if subfolders.is_active() == state.include_subfolders {
                        return;
                    }
                    state.folder.clone()
                };
                if let Some(folder) = folder {
                    ui.scan(folder, true);
                }
            }
        });
        let ui = Rc::downgrade(self);
        self.refresh.connect_clicked(move |_| {
            if let Some(ui) = ui.upgrade() {
                let folder = ui.state.borrow().folder.clone();
                if let Some(folder) = folder {
                    ui.scan(folder, false);
                }
            }
        });
        let search = self.search.clone();
        self.clear.connect_clicked(move |_| search.set_text(""));
        let ui = Rc::downgrade(self);
        self.search.connect_search_changed(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.rebuild_model();
            }
        });
        let ui = Rc::downgrade(self);
        self.sort.connect_selected_notify(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.sort_library();
                ui.rebuild_model();
            }
        });
        let ui = Rc::downgrade(self);
        self.grid.connect_activate(move |_, position| {
            if let Some(ui) = ui.upgrade() {
                if ui.selection.selected() == position {
                    ui.stage_wallpaper();
                } else {
                    ui.selection.set_selected(position);
                }
            }
        });
        let ui = Rc::downgrade(self);
        self.selection.connect_selected_item_notify(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.stage_wallpaper();
            }
        });
        let ui = Rc::downgrade(self);
        self.random.connect_clicked(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.select_random();
            }
        });
        let ui = Rc::downgrade(self);
        self.apply.connect_clicked(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.apply();
            }
        });
        let ui = Rc::downgrade(self);
        self.monitors.connect_items_changed(move |_, _, _, _| {
            if let Some(ui) = ui.upgrade() {
                ui.refresh_outputs();
            }
        });
        let ui = Rc::downgrade(self);
        self.output.connect_selected_notify(move |_| {
            if let Some(ui) = ui.upgrade()
                && !ui.updating_controls.get()
            {
                ui.load_output_controls();
            }
        });
        let ui = Rc::downgrade(self);
        self.use_default.connect_clicked(move |_| {
            if let Some(ui) = ui.upgrade()
                && let Some(output) = ui.selected_output()
            {
                ui.state.borrow_mut().draft.outputs.remove(&output);
                ui.refresh_outputs();
            }
        });
        let ui = Rc::downgrade(self);
        self.scale.connect_selected_notify(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.stage_appearance();
            }
        });
        let ui = Rc::downgrade(self);
        self.color.connect_rgba_notify(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.stage_appearance();
            }
        });
    }

    fn choose_folder(self: &Rc<Self>) {
        let folder = {
            let mut state = self.state.borrow_mut();
            if state.choosing_folder || state.scanning {
                return;
            }
            state.choosing_folder = true;
            state.folder.clone()
        };
        self.sync_controls();
        let job = self
            .runtime
            .spawn(async move { picker::choose_folder(folder.as_deref()).await });
        let ui = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let result = task_result(job).await;
            if let Some(ui) = ui.upgrade() {
                ui.state.borrow_mut().choosing_folder = false;
                match result {
                    Ok(Some(folder)) => ui.scan(folder, true),
                    Ok(None) => ui.sync_controls(),
                    Err(error) => {
                        ui.state.borrow_mut().status = Some(error);
                        ui.sync_controls();
                    }
                }
            }
        });
    }

    fn scan(self: &Rc<Self>, folder: PathBuf, remember: bool) {
        let preferences = {
            let mut state = self.state.borrow_mut();
            if state.scanning {
                return;
            }
            state.scanning = true;
            state.preferences.clone()
        };
        let include_subfolders = self.subfolders.is_active();
        self.sync_controls();
        let job = self.runtime.spawn_blocking(move || {
            let mut library = scan_folder(folder, include_subfolders)?;
            if remember {
                let config = GalleryConfig {
                    folder: Some(library.folder.clone()),
                    include_subfolders,
                };
                if let Err(error) = config::write(&preferences, &config) {
                    library.warning =
                        Some(format!("Could not save gallery preferences. {error:#}"));
                }
            }
            Ok(library)
        });
        let ui = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let result = task_result(job).await;
            if let Some(ui) = ui.upgrade() {
                ui.finish_scan(result, include_subfolders);
            }
        });
    }

    fn finish_scan(&self, result: std::result::Result<Library, String>, include_subfolders: bool) {
        let mut state = self.state.borrow_mut();
        state.scanning = false;
        match result {
            Ok(library) => {
                state.folder = Some(library.folder);
                state.include_subfolders = include_subfolders;
                state.status = library.warning;
                state.files = library.files;
                drop(state);
                self.thumbnails.clear();
                self.sort_library();
                self.rebuild_model();
            }
            Err(error) => {
                state.status = Some(error);
                let previous = state.include_subfolders;
                drop(state);
                self.subfolders.set_active(previous);
                self.sync_controls();
            }
        }
    }

    fn sort_library(&self) {
        let sort = Sort::ALL
            .get(self.sort.selected() as usize)
            .copied()
            .unwrap_or_default();
        sort_files(&mut self.state.borrow_mut().files, sort);
    }

    fn selected_output(&self) -> Option<String> {
        let index = self.output.selected().checked_sub(1)?;
        self.outputs.borrow().get(index as usize).cloned()
    }

    fn refresh_outputs(&self) {
        let selected = self.selected_output();
        let mut outputs = BTreeMap::new();
        for index in 0..self.monitors.n_items() {
            let Some(monitor) = self.monitors.item(index).and_downcast::<gdk::Monitor>() else {
                continue;
            };
            let Some(connector) = monitor.connector().filter(|name| !name.is_empty()) else {
                continue;
            };
            let label = monitor
                .model()
                .filter(|model| !model.is_empty())
                .map_or_else(
                    || connector.to_string(),
                    |model| format!("{connector} · {model}"),
                );
            outputs.insert(connector.to_string(), label);
        }
        let state = self.state.borrow();
        for connector in state
            .current
            .outputs
            .keys()
            .chain(state.draft.outputs.keys())
            .chain(selected.iter())
        {
            outputs
                .entry(connector.clone())
                .or_insert_with(|| format!("{connector} (disconnected)"));
        }
        drop(state);

        let (outputs, labels): (Vec<_>, Vec<_>) = outputs.into_iter().unzip();
        let labels: Vec<_> = std::iter::once("Default")
            .chain(labels.iter().map(String::as_str))
            .collect();
        let position = selected
            .as_ref()
            .and_then(|target| outputs.iter().position(|output| output == target))
            .map_or(0, |index| index as u32 + 1);
        self.updating_controls.set(true);
        self.outputs.replace(outputs);
        self.output_labels
            .splice(0, self.output_labels.n_items(), &labels);
        self.output.set_selected(position);
        self.updating_controls.set(false);
        self.load_output_controls();
    }

    fn load_output_controls(&self) {
        let output = self.selected_output();
        let settings = self.state.borrow().draft.settings(output.as_deref());
        self.updating_controls.set(true);
        let scale = Scale::ALL
            .iter()
            .position(|value| *value == settings.scale)
            .unwrap_or_default();
        self.scale.set_selected(scale as u32);
        let [red, green, blue] = settings
            .background
            .rgb()
            .map(|value| f32::from(value) / 255.0);
        self.color.set_rgba(&gdk::RGBA::new(red, green, blue, 1.0));
        self.sync_grid_selection();
        self.updating_controls.set(false);
        self.sync_controls();
    }

    fn sync_grid_selection(&self) {
        let output = self.selected_output();
        let wallpaper = self
            .state
            .borrow()
            .draft
            .settings(output.as_deref())
            .wallpaper;
        let selected = wallpaper.as_ref().and_then(|path| {
            (0..self.model.n_items()).find(|position| {
                self.model
                    .item(*position)
                    .and_downcast::<glib::BoxedAnyObject>()
                    .is_some_and(|item| &item.borrow::<Wallpaper>().path == path)
            })
        });
        self.selection
            .set_selected(selected.unwrap_or(gtk::INVALID_LIST_POSITION));
    }

    fn stage_wallpaper(&self) {
        if self.updating_controls.get() {
            return;
        }
        let Some(item) = self
            .selection
            .selected_item()
            .and_downcast::<glib::BoxedAnyObject>()
        else {
            self.updating_controls.set(true);
            self.sync_grid_selection();
            self.updating_controls.set(false);
            return;
        };
        let output = self.selected_output();
        let (scale, background) = self.appearance();
        let mut state = self.state.borrow_mut();
        let mut settings = state.draft.settings(output.as_deref());
        settings.wallpaper = Some(item.borrow::<Wallpaper>().path.clone());
        settings.scale = scale;
        settings.background = background;
        state.draft.set_settings(output.as_deref(), settings);
        drop(state);
        self.sync_controls();
    }

    fn stage_appearance(&self) {
        if self.updating_controls.get() {
            return;
        }
        let output = self.selected_output();
        let mut state = self.state.borrow_mut();
        let mut settings = state.draft.settings(output.as_deref());
        let (scale, background) = self.appearance();
        if settings.wallpaper.is_some()
            && (settings.scale != scale || settings.background != background)
        {
            settings.scale = scale;
            settings.background = background;
            state.draft.set_settings(output.as_deref(), settings);
        }
        drop(state);
        self.sync_controls();
    }

    fn rebuild_model(&self) {
        let query = self.search.text().trim().to_lowercase();
        let files = self
            .state
            .borrow()
            .files
            .iter()
            .filter(|file| file.search_name.contains(&query))
            .cloned()
            .map(glib::BoxedAnyObject::new)
            .collect::<Vec<_>>();
        // Replacing the visible rows can temporarily clear GTK's selection.
        self.updating_controls.set(true);
        self.model.splice(0, self.model.n_items(), &files);
        self.sync_grid_selection();
        self.updating_controls.set(false);
        let adjustment = self.scroller.vadjustment();
        adjustment.set_value(adjustment.lower());
        self.sync_controls();
    }

    fn select_random(&self) {
        let cache = self.thumbnails.cache.borrow();
        let mut choices = (0..self.model.n_items())
            .filter_map(|position| {
                self.model
                    .item(position)
                    .and_downcast::<glib::BoxedAnyObject>()
                    .filter(|item| {
                        !matches!(
                            cache.images.get(&item.borrow::<Wallpaper>().path),
                            Some(None)
                        )
                    })
                    .map(|_| position)
            })
            .collect::<Vec<_>>();
        drop(cache);
        if choices.len() > 1 {
            choices.retain(|&position| position != self.selection.selected());
        }
        if let Some(position) = fastrand::choice(choices) {
            if self.selection.selected() == position {
                self.stage_wallpaper();
            } else {
                self.selection.set_selected(position);
            }
        }
    }

    fn appearance(&self) -> (Scale, BackgroundColor) {
        let scale = Scale::ALL
            .get(self.scale.selected() as usize)
            .copied()
            .unwrap_or_default();
        let rgba = self.color.rgba();
        let rgb =
            [rgba.red(), rgba.green(), rgba.blue()].map(|value| (value * 255.0).round() as u8);
        (scale, BackgroundColor::from_rgb(rgb))
    }

    fn apply(self: &Rc<Self>) {
        let (current, draft) = {
            let mut state = self.state.borrow_mut();
            if state.applying || state.config_error.is_some() || state.current == state.draft {
                return;
            }
            state.applying = true;
            (state.current.clone(), state.draft.clone())
        };
        self.sync_controls();
        let job = self.runtime.spawn_blocking(move || {
            let session = Session::current()?;
            session::apply_layout(session.start()?, &current, &draft)?;
            Ok(draft)
        });
        let ui = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let result = task_result(job).await;
            if let Some(ui) = ui.upgrade() {
                {
                    let mut state = ui.state.borrow_mut();
                    state.applying = false;
                    match result {
                        Ok(config) => {
                            state.current = config;
                            state.status = None;
                        }
                        Err(error) => state.status = Some(error),
                    }
                }
                ui.refresh_outputs();
            }
        });
    }

    fn sync_controls(&self) {
        let output = self.selected_output();
        let state = self.state.borrow();
        let settings = state.draft.settings(output.as_deref());
        let has_items = self.model.n_items() > 0;
        let busy = state.choosing_folder || state.scanning;
        let folder = state.folder.as_ref().map(|path| path.to_string_lossy());
        self.folder_label
            .set_label(folder.as_deref().unwrap_or("No wallpaper folder selected"));
        self.folder_label.set_tooltip_text(folder.as_deref());
        self.folder.set_sensitive(!busy);
        self.subfolders
            .set_sensitive(!busy && state.folder.is_some());
        self.refresh.set_sensitive(!busy && state.folder.is_some());
        self.clear.set_sensitive(!self.search.text().is_empty());
        self.random.set_sensitive(!state.applying && has_items);
        self.grid.set_sensitive(!state.applying);
        self.output.set_sensitive(!state.applying);
        self.scale.set_sensitive(!state.applying);
        self.color.set_sensitive(!state.applying);
        self.use_default.set_visible(output.is_some());
        let overridden = output
            .as_ref()
            .is_some_and(|name| state.draft.outputs.contains_key(name));
        self.use_default
            .set_sensitive(!state.applying && overridden);
        let pending = state.current != state.draft;
        self.apply
            .set_sensitive(!state.applying && state.config_error.is_none() && pending);

        self.scroller.set_visible(has_items);
        self.empty.set_visible(!has_items);
        self.empty.set_label(if state.scanning {
            "Scanning wallpaper folder…"
        } else if state.folder.is_none() {
            "Choose a folder to browse your wallpapers."
        } else if state.files.is_empty() && state.include_subfolders {
            "No PNG or JPEG wallpapers found in this folder or its subfolders."
        } else if state.files.is_empty() {
            "No PNG or JPEG wallpapers found in this folder."
        } else {
            "No wallpapers match your search."
        });
        let target_changed = state.current.settings(output.as_deref()) != settings
            || output
                .as_ref()
                .is_some_and(|name| state.current.outputs.contains_key(name) != overridden);
        let current = if state.applying {
            "Applying wallpaper…".into()
        } else {
            let mut label = match (settings.wallpaper.as_ref(), target_changed) {
                (Some(path), true) => format!("Selected · {}", file_name(path)),
                (Some(path), false) => format!("Current · {}", file_name(path)),
                (None, true) => "Using default after Apply".into(),
                (None, false) => "No wallpaper applied".into(),
            };
            if pending && !target_changed {
                label.push_str(" · Unapplied changes");
            }
            label
        };
        self.current.set_label(&current);
        let status = state.config_error.as_deref().or(state.status.as_deref());
        self.status.set_visible(status.is_some());
        self.status.set_label(status.unwrap_or_default());
    }
}

fn controls_row() -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.set_valign(gtk::Align::Center);
    row.add_css_class("deskpaper-controls");
    row
}

fn margins(widget: &impl IsA<gtk::Widget>, spacing: i32) {
    widget.set_margin_top(spacing);
    widget.set_margin_bottom(spacing);
    widget.set_margin_start(spacing);
    widget.set_margin_end(spacing);
}

fn left_label() -> gtk::Label {
    gtk::Label::builder()
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::End)
        .build()
}

async fn task_result<T>(job: tokio::task::JoinHandle<Result<T>>) -> std::result::Result<T, String> {
    job.await
        .map_err(|error| format!("Deskpaper background task failed. {error}"))?
        .map_err(|error| format!("{error:#}"))
}

fn sort_files(files: &mut [Wallpaper], sort: Sort) {
    files.sort_unstable_by(|first, second| {
        let by_name = || {
            first
                .search_name
                .cmp(&second.search_name)
                .then_with(|| first.path.cmp(&second.path))
        };
        match sort {
            Sort::Name => by_name(),
            Sort::ReverseName => by_name().reverse(),
            Sort::Newest => second.modified.cmp(&first.modified).then_with(by_name),
            Sort::Oldest => first.modified.cmp(&second.modified).then_with(by_name),
        }
    });
}

fn scan_folder(folder: PathBuf, include_subfolders: bool) -> Result<Library> {
    let mut files = Vec::new();
    let mut warning = None;
    let mut count = 0;
    let mut directories = vec![folder.clone()];
    while let Some(directory) = directories.pop() {
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if directory != folder => {
                warning.get_or_insert_with(|| {
                    format!("Could not open subfolder {}. {error}", directory.display())
                });
                continue;
            }
            Err(error) => {
                return Err(error).with_context(|| format!("Open {}", directory.display()));
            }
        };
        for entry in entries {
            count += 1;
            ensure!(
                count <= MAX_DIRECTORY_ENTRIES,
                "The gallery can scan at most {MAX_DIRECTORY_ENTRIES} entries"
            );
            let entry = entry.with_context(|| format!("Read {}", directory.display()))?;
            let path = entry.path();
            if include_subfolders
                && directory == folder
                && entry.file_type().is_ok_and(|kind| kind.is_dir())
            {
                directories.push(path);
                continue;
            }
            let extension = path.extension().and_then(|extension| extension.to_str());
            if !extension.is_some_and(|extension| {
                ["png", "jpg", "jpeg"]
                    .iter()
                    .any(|item| extension.eq_ignore_ascii_case(item))
            }) {
                continue;
            }
            let Ok(metadata) = path.metadata() else {
                continue;
            };
            if !metadata.is_file() || path.to_str().is_none() {
                continue;
            }
            let name = file_name(&path).into_owned();
            files.push(Wallpaper {
                path,
                search_name: name.to_lowercase(),
                name,
                modified: metadata.modified().ok(),
            });
        }
    }
    Ok(Library {
        folder,
        files,
        warning,
    })
}

fn file_name(path: &Path) -> std::borrow::Cow<'_, str> {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_and_sorts_supported_files_case_insensitively() -> Result<()> {
        let directory = tempfile::tempdir()?;
        for name in ["Snow.PNG", "Lake.jpeg", "Snow.txt"] {
            fs::write(directory.path().join(name), [])?;
        }
        fs::create_dir(directory.path().join("Alpine.jpg"))?;
        let mut files = scan_folder(directory.path().to_path_buf(), false)?.files;
        sort_files(&mut files, Sort::Name);
        let names: Vec<_> = files.iter().map(|file| file.name.as_str()).collect();
        assert_eq!(names, ["Lake.jpeg", "Snow.PNG"]);
        sort_files(&mut files, Sort::ReverseName);
        let names: Vec<_> = files.iter().map(|file| file.name.as_str()).collect();
        assert_eq!(names, ["Snow.PNG", "Lake.jpeg"]);
        Ok(())
    }

    #[test]
    fn toggle_includes_wallpapers_from_immediate_subfolders() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let folder = directory.path();
        fs::create_dir_all(folder.join("subfolder/deeper"))?;
        fs::write(folder.join("root.png"), [])?;
        fs::write(folder.join("subfolder/child.JPG"), [])?;
        fs::write(folder.join("subfolder/deeper/grandchild.png"), [])?;
        std::os::unix::fs::symlink(folder.join("subfolder"), folder.join("linked"))?;

        let files = scan_folder(folder.to_path_buf(), false)?.files;
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, folder.join("root.png"));

        let mut files = scan_folder(folder.to_path_buf(), true)?.files;
        sort_files(&mut files, Sort::Name);
        let paths: Vec<_> = files.into_iter().map(|file| file.path).collect();
        assert_eq!(
            paths,
            [folder.join("subfolder/child.JPG"), folder.join("root.png")]
        );
        Ok(())
    }
}
