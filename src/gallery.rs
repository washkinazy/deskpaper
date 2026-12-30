use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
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
const THUMBNAIL_WIDTH: i32 = 216;
const THUMBNAIL_HEIGHT: i32 = 122;
const THUMBNAIL_CACHE_SIZE: usize = 192;
const THUMBNAIL_WORKERS: usize = 3;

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
    current: Config,
    files: Vec<Wallpaper>,
    choosing_folder: bool,
    scanning: bool,
    applying: bool,
    status: Option<String>,
}

impl Gallery {
    fn open(path: &Path) -> Self {
        let preferences = path.with_file_name("gallery.toml");
        let wallpaper = config::load::<Config>(path);
        let gallery = config::load::<GalleryConfig>(&preferences);
        let status = wallpaper
            .as_ref()
            .err()
            .or_else(|| gallery.as_ref().err())
            .map(|error| format!("{error:#}"));
        let current = wallpaper.unwrap_or_default();
        let folder = gallery.ok().and_then(|config| config.folder).or_else(|| {
            current
                .wallpaper
                .as_deref()
                .and_then(Path::parent)
                .map(Path::to_path_buf)
        });
        Self {
            preferences,
            folder,
            current,
            files: Vec::new(),
            choosing_folder: false,
            scanning: false,
            applying: false,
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
            workers: Arc::new(Semaphore::new(THUMBNAIL_WORKERS)),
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
    grid: gtk::GridView,
    scroller: gtk::ScrolledWindow,
    empty: gtk::Label,
    search: gtk::SearchEntry,
    sort: gtk::DropDown,
    scale: gtk::DropDown,
    color: gtk::ColorDialogButton,
    folder: gtk::Button,
    folder_label: gtk::Label,
    clear: gtk::Button,
    refresh: gtk::Button,
    random: gtk::Button,
    apply: gtk::Button,
    current: gtk::Label,
    status: gtk::Label,
}

pub fn run() -> Result<()> {
    let path = config::path()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .context("start Veil's background workers")?;
    glib::set_prgname(Some("veil"));
    gtk::init().context("open the GTK display")?;
    let display = gdk::Display::default().context("get the GTK display")?;
    let corners = gtk::CssProvider::new();
    corners.load_from_data(
        ".veil-controls > button,
         .veil-controls > dropdown > button,
         .veil-controls > colorbutton > button {
             border-radius: 4px;
         }",
    );
    gtk::style_context_add_provider_for_display(
        &display,
        &corners,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let application = gtk::Application::builder()
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let handle = runtime.handle().clone();
    application.connect_activate(move |application| {
        if let Some(window) = application.active_window() {
            window.present();
            return;
        }
        Picker::open(application, Gallery::open(&path), handle.clone());
    });
    let result = application.run_with_args::<&str>(&[]);
    ensure!(
        result == glib::ExitCode::SUCCESS,
        "Veil closed with {result:?}"
    );
    Ok(())
}

impl Picker {
    fn open(application: &gtk::Application, gallery: Gallery, runtime: tokio::runtime::Handle) {
        let window = gtk::ApplicationWindow::builder()
            .application(application)
            .title("Veil")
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
        let scale_labels = Scale::ALL.map(|scale| scale.to_string());
        let scale = gtk::DropDown::from_strings(&scale_labels.each_ref().map(String::as_str));
        scale.set_selected(
            Scale::ALL
                .iter()
                .position(|item| *item == gallery.current.scale)
                .unwrap_or_default() as u32,
        );
        let [red, green, blue] = gallery
            .current
            .background
            .rgb()
            .map(|value| f32::from(value) / 255.0);
        let color = gtk::ColorDialogButton::new(Some(
            gtk::ColorDialog::builder()
                .title("Wallpaper background")
                .with_alpha(false)
                .modal(true)
                .build(),
        ));
        color.set_rgba(&gdk::RGBA::new(red, green, blue, 1.0));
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

        let ui = Rc::new(Self {
            state: RefCell::new(gallery),
            runtime,
            thumbnails,
            model,
            selection,
            grid,
            scroller,
            empty,
            search,
            sort,
            scale,
            color,
            folder: gtk::Button::with_label("Folder…"),
            folder_label: left_label(),
            clear: gtk::Button::with_label("Clear"),
            refresh: gtk::Button::with_label("Refresh"),
            random: gtk::Button::with_label("Random"),
            apply: gtk::Button::with_label("Apply settings"),
            current: left_label(),
            status: left_label(),
        });
        ui.install(&window);
        ui.sync_controls();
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
        library.append(&self.refresh);
        library.append(&self.random);

        let appearance = controls_row();
        let scale_label = gtk::Label::new(Some("Scaling"));
        let color_label = gtk::Label::new(Some("Background"));
        appearance.append(&scale_label);
        appearance.append(&self.scale);
        appearance.append(&color_label);
        appearance.append(&self.color);
        appearance.append(&self.apply);
        self.apply.add_css_class("suggested-action");

        let footer = controls_row();
        self.current.set_hexpand(true);
        footer.append(&self.current);
        let close = gtk::Button::with_label("Close");
        footer.append(&close);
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
            if let Some(ui) = ui.upgrade()
                && let Some(file) = ui
                    .model
                    .item(position)
                    .and_downcast::<glib::BoxedAnyObject>()
            {
                ui.apply(file.borrow::<Wallpaper>().path.clone(), false);
            }
        });
        let ui = Rc::downgrade(self);
        self.random.connect_clicked(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.apply_random();
            }
        });
        let ui = Rc::downgrade(self);
        self.apply.connect_clicked(move |_| {
            if let Some(ui) = ui.upgrade() {
                let path = ui.state.borrow().current.wallpaper.clone();
                if let Some(path) = path {
                    ui.apply(path, true);
                }
            }
        });
        let ui = Rc::downgrade(self);
        self.scale.connect_selected_notify(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.sync_controls();
            }
        });
        let ui = Rc::downgrade(self);
        self.color.connect_rgba_notify(move |_| {
            if let Some(ui) = ui.upgrade() {
                ui.sync_controls();
            }
        });
        let window = window.downgrade();
        close.connect_clicked(move |_| {
            if let Some(window) = window.upgrade() {
                window.close();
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
        self.sync_controls();
        let job = self.runtime.spawn_blocking(move || {
            let mut library = scan_folder(folder)?;
            if remember {
                let config = GalleryConfig {
                    folder: Some(library.folder.clone()),
                };
                library.warning = config::write(&preferences, &config)
                    .err()
                    .map(|error| format!("Could not remember folder. {error:#}"));
            }
            Ok(library)
        });
        let ui = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let result = task_result(job).await;
            if let Some(ui) = ui.upgrade() {
                ui.finish_scan(result);
            }
        });
    }

    fn finish_scan(&self, result: std::result::Result<Library, String>) {
        let mut state = self.state.borrow_mut();
        state.scanning = false;
        match result {
            Ok(library) => {
                state.folder = Some(library.folder);
                state.status = library.warning;
                state.files = library.files;
                drop(state);
                self.thumbnails.clear();
                self.sort_library();
                self.rebuild_model();
            }
            Err(error) => {
                state.status = Some(error);
                drop(state);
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
        self.model.splice(0, self.model.n_items(), &files);
        let adjustment = self.scroller.vadjustment();
        adjustment.set_value(adjustment.lower());
        self.select_current();
        self.sync_controls();
    }

    fn select_current(&self) {
        let state = self.state.borrow();
        let selected = state.current.wallpaper.as_ref().and_then(|wallpaper| {
            (0..self.model.n_items()).find(|&position| {
                self.model
                    .item(position)
                    .and_downcast::<glib::BoxedAnyObject>()
                    .is_some_and(|item| item.borrow::<Wallpaper>().path == *wallpaper)
            })
        });
        self.selection
            .set_selected(selected.unwrap_or(gtk::INVALID_LIST_POSITION));
    }

    fn apply_random(self: &Rc<Self>) {
        let state = self.state.borrow();
        let cache = self.thumbnails.cache.borrow();
        let mut choices = (0..self.model.n_items())
            .filter_map(|position| {
                self.model
                    .item(position)
                    .and_downcast::<glib::BoxedAnyObject>()
            })
            .map(|item| item.borrow::<Wallpaper>().path.clone())
            .filter(|path| !matches!(cache.images.get(path), Some(None)))
            .collect::<Vec<_>>();
        if choices.len() > 1 {
            choices.retain(|path| Some(path) != state.current.wallpaper.as_ref());
        }
        drop(cache);
        drop(state);
        if let Some(path) = fastrand::choice(choices) {
            self.apply(path, false);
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

    fn apply(self: &Rc<Self>, path: PathBuf, settings_only: bool) {
        {
            let mut state = self.state.borrow_mut();
            if state.applying {
                return;
            }
            state.applying = true;
        }
        let (scale, background) = self.appearance();
        let config = Config {
            wallpaper: Some(path),
            scale,
            background,
        };
        self.sync_controls();
        let job = self.runtime.spawn_blocking(move || {
            let session = Session::current()?;
            session::apply(session.start()?, &config, settings_only)?;
            Ok(config)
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
                ui.select_current();
                ui.sync_controls();
            }
        });
    }

    fn sync_controls(&self) {
        let state = self.state.borrow();
        let has_items = self.model.n_items() > 0;
        let busy = state.choosing_folder || state.scanning;
        let folder = state.folder.as_ref().map(|path| path.to_string_lossy());
        self.folder_label
            .set_label(folder.as_deref().unwrap_or("No wallpaper folder selected"));
        self.folder_label.set_tooltip_text(folder.as_deref());
        self.folder.set_sensitive(!busy);
        self.refresh.set_sensitive(!busy && state.folder.is_some());
        self.clear.set_sensitive(!self.search.text().is_empty());
        self.random.set_sensitive(!state.applying && has_items);
        self.grid.set_sensitive(!state.applying);
        self.scale.set_sensitive(!state.applying);
        self.color.set_sensitive(!state.applying);
        let (scale, background) = self.appearance();
        let changed = state.current.scale != scale || state.current.background != background;
        self.apply
            .set_sensitive(!state.applying && state.current.wallpaper.is_some() && changed);

        self.scroller.set_visible(has_items);
        self.empty.set_visible(!has_items);
        self.empty.set_label(if state.scanning {
            "Scanning wallpaper folder…"
        } else if state.folder.is_none() {
            "Choose a folder to browse your wallpapers."
        } else if state.files.is_empty() {
            "No PNG or JPEG wallpapers found in this folder."
        } else {
            "No wallpapers match your search."
        });
        let current = if state.applying {
            "Applying wallpaper…".into()
        } else if let Some(path) = &state.current.wallpaper {
            format!("Current · {}", file_name(path))
        } else {
            "No wallpaper applied".into()
        };
        self.current.set_label(&current);
        self.status.set_visible(state.status.is_some());
        self.status
            .set_label(state.status.as_deref().unwrap_or_default());
    }
}

fn controls_row() -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.set_valign(gtk::Align::Center);
    row.add_css_class("veil-controls");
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
        .map_err(|error| format!("Veil background task failed. {error}"))?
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

fn scan_folder(folder: PathBuf) -> Result<Library> {
    let entries = fs::read_dir(&folder).with_context(|| format!("Open {}", folder.display()))?;
    let mut files = Vec::new();
    for (index, entry) in entries.enumerate() {
        ensure!(
            index < MAX_DIRECTORY_ENTRIES,
            "Choose a folder with at most {MAX_DIRECTORY_ENTRIES} entries"
        );
        let path = entry?.path();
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
    Ok(Library {
        folder,
        files,
        warning: None,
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
        let mut files = scan_folder(directory.path().to_path_buf())?.files;
        sort_files(&mut files, Sort::Name);
        let names: Vec<_> = files.iter().map(|file| file.name.as_str()).collect();
        assert_eq!(names, ["Lake.jpeg", "Snow.PNG"]);
        sort_files(&mut files, Sort::ReverseName);
        let names: Vec<_> = files.iter().map(|file| file.name.as_str()).collect();
        assert_eq!(names, ["Snow.PNG", "Lake.jpeg"]);
        Ok(())
    }
}
