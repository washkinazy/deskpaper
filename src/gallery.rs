use std::{
    collections::{HashMap, HashSet},
    fmt, fs,
    ops::Range,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result, ensure};
use iced::{
    Alignment, Color, Element, Fill, Pixels, Settings, Size, Subscription, Task, Theme, font, time,
    widget::{
        Id, Space, button, column, container, image, keyed_column, operation, pick_list, row,
        scrollable, sensor, slider, text, text_input, tooltip,
    },
    window,
};

use crate::{
    config::{self, BackgroundColor, Config, GalleryConfig, Scale},
    gallery_style as style, picker,
    session::{self, Session},
    smooth_wheel::smooth_wheel,
    wallpaper,
};

const APP_ID: &str = "veil";
const TEXT_SIZE: Pixels = Pixels(13.0);
const THUMBNAIL_BATCH: usize = 4;
const MAX_DIRECTORY_ENTRIES: usize = 20_000;
const THUMBNAIL_WIDTH: u32 = 216;
const THUMBNAIL_HEIGHT: u32 = 122;
const TILE_WIDTH: f32 = THUMBNAIL_WIDTH as f32 + 12.0;
const TILE_HEIGHT: f32 = 156.0;
const GRID_PADDING: f32 = 12.0;
const GRID_GAP: f32 = 12.0;
const ROW_PITCH: f32 = TILE_HEIGHT + GRID_GAP;
const OVERSCAN_ROWS: usize = 2;
const WHEEL_STEP: f32 = 60.0;
const SCROLL_TIME_CONSTANT: f32 = 0.038;

struct WheelMotion {
    position: f32,
    target: f32,
    updated: Instant,
}

impl WheelMotion {
    fn redirect(&mut self, distance: f32, limit: f32) {
        if (self.target - self.position) * distance < 0.0 {
            self.target = self.position;
        }
        self.target = (self.target + distance).clamp(0.0, limit);
    }

    fn advance(&mut self, now: Instant, limit: f32) -> bool {
        let dt = now.saturating_duration_since(self.updated).as_secs_f32();
        self.updated = now;
        self.target = self.target.min(limit);
        self.position = self.position.min(limit);
        let fraction = 1.0 - (-dt / SCROLL_TIME_CONSTANT).exp();
        self.position += (self.target - self.position) * fraction;
        if (self.target - self.position).abs() < 0.5 {
            self.position = self.target;
            true
        } else {
            false
        }
    }
}

struct GalleryViewport {
    size: Size,
    offset_y: f32,
}

impl Default for GalleryViewport {
    fn default() -> Self {
        Self {
            size: Size::new(988.0, 510.0),
            offset_y: 0.0,
        }
    }
}

struct GridWindow {
    columns: usize,
    row_count: usize,
    rows: Range<usize>,
    first_visible: usize,
    max_offset: f32,
}

impl GalleryViewport {
    fn window(&self, count: usize) -> GridWindow {
        let available_width = (self.size.width - 2.0 * GRID_PADDING).max(0.0);
        let columns = (((available_width + GRID_GAP) / (TILE_WIDTH + GRID_GAP)) as usize).max(1);
        let row_count = count.div_ceil(columns);
        let content_height = row_count as f32 * ROW_PITCH + 2.0 * GRID_PADDING;
        let max_offset = (content_height - self.size.height).max(0.0);
        let offset = self.offset_y.min(max_offset);
        let first_visible =
            (((offset - GRID_PADDING).max(0.0) / ROW_PITCH) as usize).min(row_count);
        let end_visible =
            ((offset + self.size.height - GRID_PADDING).max(0.0) / ROW_PITCH).ceil() as usize;
        let rows = first_visible.saturating_sub(OVERSCAN_ROWS)
            ..end_visible
                .max(first_visible)
                .saturating_add(OVERSCAN_ROWS)
                .min(row_count);

        GridWindow {
            columns,
            row_count,
            rows,
            first_visible,
            max_offset,
        }
    }
}

#[derive(Clone, Debug)]
struct Wallpaper {
    path: PathBuf,
    name: String,
    search_name: String,
    modified: Option<SystemTime>,
}

#[derive(Clone, Debug)]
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

#[derive(Clone, Debug)]
enum Message {
    ChooseFolder,
    FolderChosen(Outcome<Option<PathBuf>>),
    Scanned(Outcome<Library>),
    Refresh,
    Search(String),
    Sort(Sort),
    GalleryResized(Size),
    GalleryScrolled(f32),
    GalleryWheel(f32),
    ScrollFrame(Instant),
    DirectGalleryScroll,
    Thumbnails(usize, Outcome<Thumbnails>),
    Select(PathBuf),
    Random,
    ScaleChanged(Scale),
    ToggleColorPicker,
    BackgroundHex(String),
    BackgroundChannel(usize, u8),
    ApplySettings,
    Applied(Outcome<Config>),
    Close,
}

type Outcome<T> = std::result::Result<T, String>;
type Thumbnails = Vec<(PathBuf, Option<image::Handle>)>;

#[derive(Default)]
struct Gallery {
    preferences: PathBuf,
    folder: Option<PathBuf>,
    current: Config,
    scale: Scale,
    background: BackgroundColor,
    background_hex: String,
    color_picker_open: bool,
    files: Vec<Wallpaper>,
    matched: Vec<usize>,
    query: String,
    sort: Sort,
    viewport: GalleryViewport,
    wheel_motion: Option<WheelMotion>,
    thumbnails: HashMap<PathBuf, Option<image::Handle>>,
    loading_thumbnails: bool,
    grid_revision: usize,
    choosing_folder: bool,
    scanning: bool,
    applying: bool,
    status: Option<String>,
}

pub fn run() -> Result<()> {
    let path = config::path()?;
    iced::application(move || Gallery::open(&path), Gallery::update, Gallery::view)
        .title("Veil")
        .subscription(Gallery::subscription)
        .theme(style::theme())
        .settings(Settings {
            default_text_size: TEXT_SIZE,
            ..Settings::default()
        })
        .window(window::Settings {
            size: Size::new(1020.0, 720.0),
            min_size: Some(Size::new(520.0, 340.0)),
            platform_specific: window::settings::PlatformSpecific {
                application_id: APP_ID.into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .run()
        .context("open Veil")
}

impl Gallery {
    fn open(path: &Path) -> (Self, Task<Message>) {
        let preferences = path.with_file_name("gallery.toml");
        let wallpaper = config::load::<Config>(path);
        let gallery = config::load::<GalleryConfig>(&preferences);
        let status = wallpaper.as_ref().err().or_else(|| gallery.as_ref().err());
        let status = status.map(|error| format!("{error:#}"));
        let current = wallpaper.unwrap_or_default();
        let folder = gallery.ok().and_then(|config| config.folder).or_else(|| {
            current
                .wallpaper
                .as_deref()
                .and_then(Path::parent)
                .map(Path::to_path_buf)
        });
        let mut app = Self {
            preferences,
            scale: current.scale,
            background: current.background,
            background_hex: current.background.to_string(),
            current,
            folder: folder.clone(),
            status,
            ..Self::default()
        };
        let task = folder.map_or_else(Task::none, |folder| app.scan(folder, false));
        (app, task)
    }

    fn subscription(&self) -> Subscription<Message> {
        if self.wheel_motion.is_some() {
            time::every(Duration::from_millis(16)).map(Message::ScrollFrame)
        } else {
            Subscription::none()
        }
    }

    fn scroll_with_wheel(&mut self, lines: f32) -> Task<Message> {
        if !lines.is_finite() {
            return Task::none();
        }
        let limit = self.viewport.window(self.matched.len()).max_offset;
        let position = self.viewport.offset_y.min(limit);
        let motion = self.wheel_motion.get_or_insert_with(|| WheelMotion {
            position,
            target: position,
            updated: Instant::now(),
        });
        motion.redirect(-lines * WHEEL_STEP, limit);
        if motion.position == motion.target {
            self.wheel_motion = None;
        }
        Task::none()
    }

    fn animate_scroll(&mut self, now: Instant) -> Task<Message> {
        let limit = self.viewport.window(self.matched.len()).max_offset;
        let Some(motion) = &mut self.wheel_motion else {
            return Task::none();
        };
        let settled = motion.advance(now, limit);
        let offset = motion.position;
        if settled {
            self.wheel_motion = None;
        }
        operation::scroll_to(
            Id::new("gallery"),
            scrollable::AbsoluteOffset {
                x: None,
                y: Some(offset),
            },
        )
    }

    fn scan(&mut self, folder: PathBuf, remember: bool) -> Task<Message> {
        self.scanning = true;
        let preferences = self.preferences.clone();
        Task::perform(
            background(move || {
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
            }),
            Message::Scanned,
        )
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ChooseFolder => {
                self.choosing_folder = true;
                let folder = self.folder.clone();
                Task::perform(
                    async move {
                        picker::choose_folder(folder.as_deref())
                            .await
                            .map_err(|error| format!("{error:#}"))
                    },
                    Message::FolderChosen,
                )
            }
            Message::FolderChosen(result) => {
                self.choosing_folder = false;
                match result {
                    Ok(Some(folder)) => self.scan(folder, true),
                    Ok(None) => Task::none(),
                    Err(error) => self.show_error(error),
                }
            }
            Message::Scanned(result) => {
                self.scanning = false;
                match result {
                    Ok(library) => {
                        self.folder = Some(library.folder);
                        self.status = library.warning;
                        self.files = library.files;
                        self.sort_files();
                        self.reset_grid()
                    }
                    Err(error) => {
                        self.status = Some(error);
                        self.load_thumbnails()
                    }
                }
            }
            Message::Refresh => {
                let Some(folder) = self.folder.clone() else {
                    return Task::none();
                };
                self.scan(folder, false)
            }
            Message::Search(query) => {
                self.query = query;
                self.reset_grid()
            }
            Message::Sort(sort) => {
                self.sort = sort;
                self.sort_files();
                self.reset_grid()
            }
            Message::GalleryResized(size) => {
                self.viewport.size = size;
                self.load_thumbnails()
            }
            Message::GalleryScrolled(offset_y) => {
                let previous = self.viewport.window(self.matched.len());
                self.viewport.offset_y = offset_y;
                let current = self.viewport.window(self.matched.len());
                if previous.rows == current.rows && previous.first_visible == current.first_visible
                {
                    Task::none()
                } else {
                    self.load_thumbnails()
                }
            }
            Message::GalleryWheel(lines) => self.scroll_with_wheel(lines),
            Message::ScrollFrame(now) => self.animate_scroll(now),
            Message::DirectGalleryScroll => {
                self.wheel_motion = None;
                Task::none()
            }
            Message::Thumbnails(revision, result) => {
                self.loading_thumbnails = false;
                if revision == self.grid_revision {
                    match result {
                        Ok(loaded) => self.thumbnails.extend(loaded),
                        Err(error) => return self.show_error(error),
                    }
                }
                self.load_thumbnails()
            }
            Message::Select(path) => self.apply(path, false),
            Message::Random => {
                let mut choices: Vec<_> = self
                    .matched
                    .iter()
                    .map(|&index| &self.files[index])
                    .collect();
                choices.retain(|file| !matches!(self.thumbnails.get(&file.path), Some(None)));
                if choices.len() > 1 {
                    choices.retain(|file| Some(&file.path) != self.current.wallpaper.as_ref());
                }
                let chosen = fastrand::choice(choices).map(|file| file.path.clone());
                chosen.map_or_else(Task::none, |path| self.apply(path, false))
            }
            Message::ScaleChanged(scale) => {
                if !self.applying {
                    self.scale = scale;
                }
                Task::none()
            }
            Message::ToggleColorPicker => {
                self.color_picker_open = !self.color_picker_open;
                Task::none()
            }
            Message::BackgroundHex(value) => {
                if !self.applying {
                    if let Ok(color) = value.parse() {
                        self.background = color;
                    }
                    self.background_hex = value;
                }
                Task::none()
            }
            Message::BackgroundChannel(channel, value) => {
                if !self.applying {
                    let mut rgb = self.background.rgb();
                    rgb[channel] = value;
                    self.background = BackgroundColor::from_rgb(rgb);
                    self.background_hex = self.background.to_string();
                }
                Task::none()
            }
            Message::ApplySettings => {
                if let Some(path) = self.current.wallpaper.clone() {
                    self.apply(path, true)
                } else {
                    Task::none()
                }
            }
            Message::Applied(result) => {
                self.applying = false;
                match result {
                    Ok(config) => {
                        self.background_hex = config.background.to_string();
                        self.current = config;
                        self.status = None;
                        Task::none()
                    }
                    Err(error) => self.show_error(error),
                }
            }
            Message::Close => iced::exit(),
        }
    }

    fn show_error(&mut self, error: String) -> Task<Message> {
        self.status = Some(error);
        Task::none()
    }

    fn sort_files(&mut self) {
        self.files.sort_unstable_by(|first, second| {
            let by_name = || {
                first
                    .search_name
                    .cmp(&second.search_name)
                    .then_with(|| first.path.cmp(&second.path))
            };
            match self.sort {
                Sort::Name => by_name(),
                Sort::ReverseName => by_name().reverse(),
                Sort::Newest => second.modified.cmp(&first.modified).then_with(by_name),
                Sort::Oldest => first.modified.cmp(&second.modified).then_with(by_name),
            }
        });
    }

    fn reset_grid(&mut self) -> Task<Message> {
        let query = self.query.trim().to_lowercase();
        self.matched = self
            .files
            .iter()
            .enumerate()
            .filter_map(|(index, file)| file.search_name.contains(&query).then_some(index))
            .collect();
        self.wheel_motion = None;
        self.viewport.offset_y = 0.0;
        self.thumbnails.clear();
        self.grid_revision += 1;
        Task::batch([
            operation::scroll_to(
                Id::new("gallery"),
                scrollable::AbsoluteOffset {
                    x: Some(0.0),
                    y: Some(0.0),
                },
            ),
            self.load_thumbnails(),
        ])
    }

    fn load_thumbnails(&mut self) -> Task<Message> {
        if self.scanning {
            return Task::none();
        }

        let grid = self.viewport.window(self.matched.len());
        let first = grid.rows.start * grid.columns;
        let after_last = (grid.rows.end * grid.columns).min(self.matched.len());
        let nearby: Vec<_> = self.matched[first..after_last]
            .iter()
            .map(|&index| self.files[index].path.clone())
            .collect();
        // A gallery may have thousands of images. Keep decoded thumbnails near
        // the viewport, regardless of how far the user has scrolled.
        let cached_paths: HashSet<_> = nearby.iter().collect();
        self.thumbnails
            .retain(|path, _| cached_paths.contains(path));
        if self.loading_thumbnails {
            return Task::none();
        }

        let visible_start =
            ((grid.first_visible - grid.rows.start) * grid.columns).min(nearby.len());
        let (before, from_visible) = nearby.split_at(visible_start);
        let paths: Vec<_> = from_visible
            .iter()
            .chain(before)
            .filter(|path| !self.thumbnails.contains_key(*path))
            .take(THUMBNAIL_BATCH)
            .cloned()
            .collect();
        if paths.is_empty() {
            return Task::none();
        }
        self.loading_thumbnails = true;
        let revision = self.grid_revision;
        Task::perform(
            background(move || {
                Ok(paths
                    .into_iter()
                    .map(|path| {
                        let preview = wallpaper::load(&path)
                            .and_then(|source| {
                                wallpaper::fill(&source, THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT)
                            })
                            .ok()
                            .map(|preview| {
                                image::Handle::from_rgba(
                                    THUMBNAIL_WIDTH,
                                    THUMBNAIL_HEIGHT,
                                    preview.into_raw(),
                                )
                            });
                        (path, preview)
                    })
                    .collect())
            }),
            move |result| Message::Thumbnails(revision, result),
        )
    }

    fn apply(&mut self, path: PathBuf, settings_only: bool) -> Task<Message> {
        if self.applying {
            return Task::none();
        }
        let Ok(color) = self.background_hex.parse() else {
            return self.show_error("Enter the background color as #RRGGBB.".into());
        };
        let config = Config {
            wallpaper: Some(path),
            scale: self.scale,
            background: color,
        };
        self.applying = true;
        Task::perform(
            background(move || {
                let session = Session::current()?;
                session::apply(session.start()?, &config, settings_only)?;
                Ok(config)
            }),
            Message::Applied,
        )
    }

    fn appearance_controls(&self) -> Element<'_, Message> {
        let valid_color = self.background_hex.parse::<BackgroundColor>().is_ok();
        let can_apply = !self.applying
            && valid_color
            && self.current.wallpaper.is_some()
            && (self.current.scale != self.scale || self.current.background != self.background);
        let color = self.background.rgb();
        let swatch = container(text(""))
            .width(16)
            .height(16)
            .style(move |theme: &Theme| {
                container::Style::default()
                    .background(Color::from_rgb8(color[0], color[1], color[2]))
                    .border(iced::Border {
                        color: theme.palette().text.scale_alpha(0.35),
                        width: 1.0,
                        radius: 3.0.into(),
                    })
            });
        let controls = row![
            text("Scaling").color(style::SECONDARY),
            pick_list(Scale::ALL, Some(self.scale), Message::ScaleChanged)
                .style(style::select)
                .menu_style(style::choices)
                .padding([8, 12]),
            button(
                row![swatch, text("Background…")]
                    .spacing(6)
                    .align_y(Alignment::Center)
            )
            .padding([8, 14])
            .style(style::tonal)
            .on_press(Message::ToggleColorPicker),
            button("Apply settings")
                .padding([8, 14])
                .style(style::primary)
                .on_press_maybe(can_apply.then_some(Message::ApplySettings)),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let mut layout = column![controls].spacing(8);
        if self.color_picker_open {
            let channels = row(color.into_iter().enumerate().map(|(index, value)| {
                column![
                    text(format!("{}  {value}", ["Red", "Green", "Blue"][index]))
                        .color(style::SECONDARY),
                    slider(0.0..=255.0, f32::from(value), move |value| {
                        Message::BackgroundChannel(index, value as u8)
                    })
                    .style(style::channel),
                ]
                .spacing(4)
                .width(Fill)
                .into()
            }))
            .spacing(12)
            .width(Fill);
            let hex = row![
                text("Hex").color(style::SECONDARY),
                text_input("#RRGGBB", &self.background_hex)
                    .style(style::input)
                    .padding([8, 10])
                    .on_input_maybe((!self.applying).then_some(Message::BackgroundHex))
                    .width(115),
            ]
            .spacing(6)
            .align_y(Alignment::Center);
            let mut picker = column![row![channels, hex].spacing(12).align_y(Alignment::Center)];
            if !valid_color {
                picker = picker.push(text("Enter a color as #RRGGBB.").color(style::ERROR));
            }
            layout = layout.push(
                container(picker.spacing(4))
                    .style(style::inset)
                    .width(Fill)
                    .padding(12),
            );
        }
        layout.into()
    }

    fn view(&self) -> Element<'_, Message> {
        let folder_busy = self.choosing_folder || self.scanning;
        let toolbar = row![
            button("Folder…")
                .padding([9, 16])
                .style(style::primary)
                .on_press_maybe((!folder_busy).then_some(Message::ChooseFolder)),
            text_input("Search wallpapers", &self.query)
                .padding([9, 12])
                .style(style::input)
                .on_input(Message::Search)
                .width(Fill),
            button("Clear")
                .padding([9, 12])
                .style(style::quiet)
                .on_press_maybe((!self.query.is_empty()).then(|| Message::Search(String::new()))),
            pick_list(Sort::ALL, Some(self.sort), Message::Sort)
                .style(style::select)
                .menu_style(style::choices)
                .padding([9, 12]),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        let library = row![
            container(
                text(self.folder.as_ref().map_or_else(
                    || "No wallpaper folder selected".into(),
                    |folder| folder.display().to_string(),
                ))
                .wrapping(text::Wrapping::None)
                .color(style::SECONDARY),
            )
            .clip(true)
            .width(Fill),
            button("Refresh")
                .padding([7, 12])
                .style(style::quiet)
                .on_press_maybe(
                    (!folder_busy && self.folder.is_some()).then_some(Message::Refresh)
                ),
            button("Random")
                .padding([7, 12])
                .style(style::tonal)
                .on_press_maybe(
                    (!self.applying && !self.matched.is_empty()).then_some(Message::Random)
                ),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        let content = self.grid();
        let selection = if self.applying {
            "Applying wallpaper…".into()
        } else if let Some(wallpaper) = &self.current.wallpaper {
            format!("Current · {}", file_name(wallpaper))
        } else {
            "No wallpaper applied".into()
        };
        let footer = row![
            container(
                text(selection)
                    .wrapping(text::Wrapping::None)
                    .color(style::SECONDARY)
            )
            .clip(true)
            .width(Fill),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        let footer = footer.push(
            button("Close")
                .padding([7, 12])
                .style(style::quiet)
                .on_press(Message::Close),
        );

        let top = container(column![toolbar, library].spacing(8))
            .padding(12)
            .width(Fill)
            .style(style::section);

        let mut bottom = column![self.appearance_controls(), footer].spacing(8);
        if let Some(status) = &self.status {
            bottom = bottom.push(text(status).color(style::SECONDARY));
        }
        let bottom = container(bottom)
            .padding(12)
            .width(Fill)
            .style(style::section);

        column![
            top,
            container(content)
                .width(Fill)
                .height(Fill)
                .style(style::section),
            bottom,
        ]
        .spacing(12)
        .padding(16)
        .into()
    }

    fn grid(&self) -> Element<'_, Message> {
        if self.matched.is_empty() {
            let message = if self.scanning {
                "Scanning wallpaper folder…"
            } else if self.folder.is_none() {
                "Choose a folder to browse your wallpapers."
            } else if self.files.is_empty() {
                "No PNG or JPEG wallpapers found in this folder."
            } else {
                "No wallpapers match your search."
            };
            return container(text(message).color(style::SECONDARY))
                .center(Fill)
                .into();
        }

        let grid = self.viewport.window(self.matched.len());
        // Fixed row heights preserve the full scroll range while only nearby
        // rows have widgets and image handles.
        let padding = |rows| Space::new().height(GRID_PADDING + rows as f32 * ROW_PITCH);
        let content = keyed_column(
            std::iter::once(((0, self.grid_revision), padding(grid.rows.start).into()))
                .chain(grid.rows.clone().map(|index| {
                    let first = index * grid.columns;
                    let after_last = (first + grid.columns).min(self.matched.len());
                    let tiles = self.matched[first..after_last]
                        .iter()
                        .map(|&item| self.tile(&self.files[item]));
                    let row = row(tiles).height(ROW_PITCH).spacing(GRID_GAP);
                    ((index + 1, self.grid_revision), row.into())
                }))
                .chain(std::iter::once((
                    (usize::MAX, self.grid_revision),
                    padding(grid.row_count - grid.rows.end).into(),
                ))),
        )
        .width(Fill)
        .padding([0.0, GRID_PADDING]);
        sensor(smooth_wheel(
            scrollable(content)
                .id(Id::new("gallery"))
                .direction(scrollable::Direction::Vertical(
                    scrollable::Scrollbar::new().width(8).scroller_width(6),
                ))
                .on_scroll(|viewport| Message::GalleryScrolled(viewport.absolute_offset().y))
                .width(Fill)
                .height(Fill),
            Message::GalleryWheel,
            self.wheel_motion
                .is_some()
                .then_some(|| Message::DirectGalleryScroll),
        ))
        .on_resize(Message::GalleryResized)
        .into()
    }

    fn tile<'a>(&'a self, file: &'a Wallpaper) -> Element<'a, Message> {
        let current = self.current.wallpaper.as_ref() == Some(&file.path);
        let preview: Element<'_, _> = match self.thumbnails.get(&file.path) {
            Some(Some(handle)) => image(handle.clone())
                .width(Fill)
                .height(Fill)
                .border_radius(5.0)
                .into(),
            Some(None) => container(text("Preview unavailable").color(style::SECONDARY))
                .center(Fill)
                .style(style::inset)
                .into(),
            None => container(text("Loading…").color(style::SECONDARY))
                .center(Fill)
                .style(style::inset)
                .into(),
        };
        let card = column![
            container(preview)
                .width(THUMBNAIL_WIDTH as f32)
                .height(THUMBNAIL_HEIGHT as f32)
                .clip(true),
            container(
                text(&file.name)
                    .font(if current {
                        iced::Font {
                            weight: font::Weight::Bold,
                            ..iced::Font::DEFAULT
                        }
                    } else {
                        iced::Font::DEFAULT
                    })
                    .wrapping(text::Wrapping::None),
            )
            .clip(true)
            .width(THUMBNAIL_WIDTH as f32),
        ]
        .spacing(6);
        tooltip(
            button(card)
                .width(TILE_WIDTH)
                .height(TILE_HEIGHT)
                .padding(6)
                .style(move |_, status| style::thumbnail(current, status))
                .on_press_maybe((!self.applying).then(|| Message::Select(file.path.clone()))),
            container(text(&file.name))
                .padding([6, 10])
                .style(style::inset),
            tooltip::Position::Top,
        )
        .into()
    }
}

async fn background<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T> + Send + 'static,
) -> Outcome<T> {
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|error| format!("Veil background task failed. {error}"))?
        .map_err(|error| format!("{error:#}"))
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
    fn wheel_animation_approaches_target_and_reverses_without_a_jump() {
        let now = Instant::now();
        let mut motion = WheelMotion {
            position: 100.0,
            target: 100.0,
            updated: now,
        };
        motion.redirect(WHEEL_STEP, 300.0);
        assert!(!motion.advance(now + Duration::from_millis(16), 300.0));
        let first_frame = motion.position;
        assert!(first_frame > 100.0 && first_frame < 160.0);
        motion.redirect(-WHEEL_STEP, 300.0);
        assert_eq!(motion.position, first_frame);
        assert!(motion.target < first_frame);
        assert!(motion.advance(now + Duration::from_millis(220), 300.0));
        assert_eq!(motion.position, motion.target);
    }

    #[test]
    fn scroll_window_moves_through_large_libraries_with_bounded_rows() {
        let size = Size::new(1000.0, 510.0);
        let top = GalleryViewport {
            size,
            offset_y: 0.0,
        }
        .window(MAX_DIRECTORY_ENTRIES);
        assert_eq!(top.columns, 4);
        assert_eq!(top.row_count, 5000);
        assert_eq!(top.rows.start, 0);
        assert!(top.rows.len() < 10);

        let later = GalleryViewport {
            size,
            offset_y: 100.0 * ROW_PITCH + GRID_PADDING,
        }
        .window(MAX_DIRECTORY_ENTRIES);
        assert_eq!(later.first_visible, 100);
        assert_eq!(later.rows.start, 98);
        assert!(later.rows.len() < 10);

        let bottom = GalleryViewport {
            size,
            offset_y: f32::MAX,
        }
        .window(101);
        assert_eq!(bottom.rows.end, 26);
        assert!(bottom.rows.start < bottom.first_visible);
        let short = GalleryViewport {
            size,
            offset_y: ROW_PITCH * 5.0,
        }
        .window(2);
        assert_eq!(short.rows, 0..1);
    }

    #[test]
    fn scans_and_filters_supported_files_case_insensitively() -> Result<()> {
        let directory = tempfile::tempdir()?;
        for name in ["Snow.PNG", "Lake.jpeg", "Snow.txt"] {
            fs::write(directory.path().join(name), [])?;
        }
        fs::create_dir(directory.path().join("Alpine.jpg"))?;
        let library = scan_folder(directory.path().to_path_buf())?;
        let mut gallery = Gallery {
            files: library.files,
            ..Gallery::default()
        };
        gallery.sort_files();
        let _ = gallery.reset_grid();
        let names: Vec<_> = gallery
            .matched
            .iter()
            .map(|&item| gallery.files[item].name.as_str())
            .collect();
        assert_eq!(names, ["Lake.jpeg", "Snow.PNG"]);

        gallery.query = " SNOW ".into();
        let _ = gallery.reset_grid();
        let names: Vec<_> = gallery
            .matched
            .iter()
            .map(|&item| gallery.files[item].name.as_str())
            .collect();
        assert_eq!(names, ["Snow.PNG"]);
        Ok(())
    }
}
