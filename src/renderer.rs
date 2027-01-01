use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Instant,
};

use anyhow::{Context, Result, bail, ensure};
use calloop::{EventLoop, channel};
use calloop_wayland_source::WaylandSource;
use image::RgbaImage;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_dispatch2, delegate_registry,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
    shm::{
        Shm, ShmHandler,
        slot::{Buffer, SlotPool},
    },
};
use wayland_client::{
    Connection, QueueHandle,
    globals::registry_queue_init,
    protocol::{wl_output, wl_shm, wl_surface},
};

use crate::{
    config::{self, Config, WallpaperSettings},
    session::{Instance, Request, Update},
    wallpaper,
};

struct Output {
    output: wl_output::WlOutput,
    layer: LayerSurface,
    name: Option<String>,
    size: (u32, u32),
    scale: i32,
    mapped: bool,
    using_fallback: bool,
    dirty: bool,
}

struct Renderer {
    registry: RegistryState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    backgrounds: Vec<Output>,
    selection: Config,
    config_path: PathBuf,
    jobs: mpsc::Sender<RenderJob>,
    pending: Option<Request>,
    rendering: bool,
    output_revision: u64,
}

// Only one job is sent at a time. Output events coalesce while it runs.
type RenderJob = Box<dyn FnOnce(&mut SlotPool, &mut SourceImage) -> Completion + Send>;

struct OutputSpec {
    name: Option<String>,
    size: (u32, u32),
    scale: i32,
    using_fallback: bool,
}

impl From<&Output> for OutputSpec {
    fn from(output: &Output) -> Self {
        Self {
            name: output.name.clone(),
            size: output.size,
            scale: output.scale,
            using_fallback: output.using_fallback,
        }
    }
}

struct PreparedSurface {
    buffer: Option<Buffer>,
    using_fallback: bool,
}

struct PreparedUpdate {
    saved: Config,
    selection: Config,
    restore: bool,
    surfaces: Vec<(usize, PreparedSurface)>,
}

struct Completion {
    output_revision: u64,
    result: RenderResult,
}

enum RenderResult {
    Draw(usize, Result<PreparedSurface>),
    Update(Request, Result<Box<PreparedUpdate>>),
}

const MAX_PREPARED_PIXELS: u64 = 64 * 1024 * 1024;

// Keep one decoded source for redraws. Disconnected outputs can have saved
// overrides without keeping their images in memory.
#[derive(Default)]
struct SourceImage {
    path: Option<PathBuf>,
    image: RgbaImage,
}

impl SourceImage {
    fn load(&mut self, path: &Path) -> Result<&RgbaImage> {
        if self.path.as_deref() != Some(path) {
            ensure!(path.is_absolute(), "wallpaper path must be absolute");
            self.path = None;
            self.image = RgbaImage::default();
            self.image = wallpaper::load(path)?;
            self.path = Some(path.to_path_buf());
        }
        Ok(&self.image)
    }
}

pub fn run(config_path: PathBuf, mut instance: Instance<'_>) -> Result<()> {
    let conn = Connection::connect_to_env().context("connect to Wayland")?;
    let (globals, queue) = registry_queue_init(&conn).context("read Wayland globals")?;
    let handle = queue.handle();
    let shm = Shm::bind(&globals, &handle).context("bind Wayland shared memory")?;
    let selection = config::load_selection(&config_path).unwrap_or_else(|err| {
        eprintln!("deskpaper: restore wallpaper: {err:#}");
        Config::default()
    });
    let mut pool = SlotPool::new(4096, &shm).context("allocate wallpaper buffer pool")?;
    let (jobs, work) = mpsc::channel::<RenderJob>();
    let (completed, completions) = channel::channel::<Completion>();
    thread::Builder::new()
        .name("deskpaper-render".into())
        .spawn(move || {
            let mut source = SourceImage::default();
            for job in work {
                if completed.send(job(&mut pool, &mut source)).is_err() {
                    break;
                }
            }
        })
        .context("start the wallpaper rendering worker")?;
    let mut state = Renderer {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &handle),
        compositor: CompositorState::bind(&globals, &handle)
            .context("bind the Wayland compositor")?,
        layer_shell: LayerShell::bind(&globals, &handle).context("bind Wayland layer shell")?,
        shm,
        backgrounds: Vec::new(),
        selection,
        config_path,
        jobs,
        pending: None,
        rendering: false,
        output_revision: 0,
    };
    let mut event_loop: EventLoop<Renderer> =
        EventLoop::try_new().context("start the renderer event loop")?;
    let (sender, requests) = channel::channel::<Request>();
    event_loop
        .handle()
        .insert_source(requests, |event, _, renderer| {
            if let channel::Event::Msg(request) = event {
                renderer.enqueue(request);
            }
        })
        .map_err(|err| anyhow::anyhow!("listen for wallpaper updates: {err}"))?;
    let signal = event_loop.get_signal();
    event_loop
        .handle()
        .insert_source(completions, move |event, _, renderer| match event {
            channel::Event::Msg(completion) => renderer.complete(completion),
            channel::Event::Closed => {
                signal.stop();
            }
        })
        .map_err(|err| anyhow::anyhow!("listen for prepared wallpapers: {err}"))?;
    WaylandSource::new(conn, queue)
        .insert(event_loop.handle())
        .map_err(|err| anyhow::anyhow!("listen for Wayland events: {err}"))?;
    instance.listen(sender)?;
    event_loop
        .run(None, &mut state, Renderer::schedule)
        .context("dispatch wallpaper events")?;
    bail!("wallpaper rendering worker stopped")
}

impl Renderer {
    fn enqueue(&mut self, request: Request) {
        if self.pending.is_some() {
            let _ = request.reply.send(Err(anyhow::anyhow!(
                "another wallpaper update is waiting. Try again"
            )));
        } else {
            self.pending = Some(request);
        }
    }

    fn schedule(&mut self) {
        if self.rendering {
            return;
        }
        let output_revision = self.output_revision;
        let job: RenderJob = if let Some(request) = self.pending.take() {
            let current = self.selection.clone();
            let config_path = self.config_path.clone();
            let outputs: Vec<_> = self.backgrounds.iter().map(OutputSpec::from).collect();
            Box::new(move |pool, source| {
                // A restore or apply must see files changed since the previous draw.
                *source = SourceImage::default();
                let result =
                    prepare_update(pool, source, &config_path, &current, &outputs, &request)
                        .map(Box::new);
                Completion {
                    output_revision,
                    result: RenderResult::Update(request, result),
                }
            })
        } else if let Some(index) = self
            .backgrounds
            .iter()
            .position(|output| output.dirty && output.size.0 != 0 && output.size.1 != 0)
        {
            let output = &mut self.backgrounds[index];
            output.dirty = false;
            let output = OutputSpec::from(&*output);
            let settings = self.selection.settings(output.name.as_deref());
            let default = self.selection.settings(None);
            Box::new(move |pool, source| Completion {
                output_revision,
                result: RenderResult::Draw(
                    index,
                    prepare_draw(pool, source, &output, &settings, &default),
                ),
            })
        } else {
            return;
        };
        // A stopped worker closes the completion channel and exits the event loop.
        self.rendering = self.jobs.send(job).is_ok();
    }

    fn complete(&mut self, completion: Completion) {
        self.rendering = false;
        let stale = completion.output_revision != self.output_revision;
        match completion.result {
            RenderResult::Draw(_, _) if stale => {
                // The output index may have changed while the job was running.
                for output in &mut self.backgrounds {
                    output.dirty = true;
                }
            }
            RenderResult::Draw(index, surface) => {
                let output = &mut self.backgrounds[index];
                if let Err(error) = surface.and_then(|surface| output.present(surface)) {
                    eprintln!("deskpaper: render wallpaper: {error:#}");
                }
            }
            RenderResult::Update(request, prepared) => {
                let active = ensure_request_active(request.deadline);
                if stale && active.is_ok() && self.pending.is_none() {
                    self.pending = Some(request);
                    return;
                }
                let result = active.and_then(|()| {
                    ensure!(
                        !stale,
                        "the displays changed while preparing wallpapers. Try again"
                    );
                    self.apply_prepared(*prepared?, request.deadline)
                });
                let _ = request.reply.send(result);
            }
        }
    }

    fn apply_prepared(&mut self, update: PreparedUpdate, deadline: Instant) -> Result<()> {
        if !update.restore {
            config::write_selection(
                &self.config_path,
                &update.saved,
                &update.selection,
                deadline,
            )?;
        }
        self.selection = update.selection;
        for (index, surface) in update.surfaces {
            let output = &mut self.backgrounds[index];
            if let Err(error) = output.present(surface) {
                // Saving has already succeeded. Retry presentation on this output.
                output.dirty = true;
                eprintln!("deskpaper: present wallpaper: {error:#}");
            }
        }
        Ok(())
    }

    fn redraw(&mut self, index: usize) {
        self.backgrounds[index].dirty = true;
        self.output_revision += 1;
    }
}

fn prepare_update(
    pool: &mut SlotPool,
    source: &mut SourceImage,
    config_path: &Path,
    current: &Config,
    outputs: &[OutputSpec],
    request: &Request,
) -> Result<PreparedUpdate> {
    let deadline = request.deadline;
    ensure_request_active(deadline)?;
    let saved = config::load_selection(config_path)?;
    let restore = matches!(request.update, Update::Restore);
    let selection = match &request.update {
        Update::Restore => saved.clone(),
        Update::ApplyLayout { expected, next } => {
            ensure!(
                &saved == expected,
                "the saved wallpapers changed. Reopen Deskpaper to edit them"
            );
            next.clone()
        }
    };

    if restore {
        validate_restore(source, &selection, outputs, deadline)?;
    } else {
        validate_changes(source, &saved, &selection, deadline)?;
    }

    let default = selection.settings(None);
    let default_changed = default != current.settings(None);
    let mut prepared_pixels = 0;
    let mut surfaces = Vec::new();
    for (index, output) in outputs.iter().enumerate() {
        if output.size.0 == 0 || output.size.1 == 0 {
            continue;
        }
        let name = output.name.as_deref();
        let settings = selection.settings(name);
        let (settings, using_fallback) = if restore || settings != current.settings(name) {
            (settings, false)
        } else if output.using_fallback && default_changed {
            (default.clone(), true)
        } else {
            continue;
        };
        ensure_request_active(deadline)?;
        if settings.wallpaper.is_some() || (restore && default.wallpaper.is_some()) {
            let (width, height) = output.pixel_size()?;
            prepared_pixels += u64::from(width) * u64::from(height);
            ensure!(
                prepared_pixels <= MAX_PREPARED_PIXELS,
                "the wallpaper update exceeds the combined display size limit"
            );
        }
        let surface = if restore {
            match prepare_draw(pool, source, output, &settings, &default) {
                Ok(surface) => surface,
                Err(error) => {
                    eprintln!("deskpaper: restore wallpaper: {error:#}");
                    continue;
                }
            }
        } else {
            PreparedSurface {
                buffer: render_buffer(pool, source, output, &settings)?,
                using_fallback,
            }
        };
        surfaces.push((index, surface));
    }
    Ok(PreparedUpdate {
        saved,
        selection,
        restore,
        surfaces,
    })
}

fn validate_restore(
    source: &mut SourceImage,
    selection: &Config,
    outputs: &[OutputSpec],
    deadline: Instant,
) -> Result<()> {
    let default = selection.wallpaper.as_ref().filter(|_| !outputs.is_empty());
    let overrides = outputs.iter().filter_map(|output| {
        selection
            .outputs
            .get(output.name.as_deref()?)?
            .wallpaper
            .as_ref()
    });
    let mut first_error = None;
    for path in default.into_iter().chain(overrides) {
        ensure_request_active(deadline)?;
        match source.load(path) {
            Ok(_) => return Ok(()),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    if let Some(error) = first_error {
        bail!("none of the wallpapers for connected displays could be loaded: {error:#}");
    }
    Ok(())
}

fn validate_changes(
    source: &mut SourceImage,
    saved: &Config,
    selection: &Config,
    deadline: Instant,
) -> Result<()> {
    if saved.settings(None) != selection.settings(None)
        && let Some(path) = &selection.wallpaper
    {
        source.load(path).context("load the default wallpaper")?;
    }
    for (name, settings) in &selection.outputs {
        if saved.outputs.get(name) != Some(settings) {
            ensure_request_active(deadline)?;
            let path = settings
                .wallpaper
                .as_deref()
                .with_context(|| format!("choose a wallpaper for {name}"))?;
            source
                .load(path)
                .with_context(|| format!("load the wallpaper for {name}"))?;
        }
    }
    Ok(())
}

fn prepare_draw(
    pool: &mut SlotPool,
    source: &mut SourceImage,
    output: &OutputSpec,
    settings: &WallpaperSettings,
    default: &WallpaperSettings,
) -> Result<PreparedSurface> {
    match render_buffer(pool, source, output, settings) {
        Ok(buffer) => Ok(PreparedSurface {
            buffer,
            using_fallback: false,
        }),
        Err(error) if settings != default => {
            let name = output.name.as_deref().unwrap_or("unnamed display");
            eprintln!("deskpaper: render wallpaper for {name}: {error:#}");
            Ok(PreparedSurface {
                buffer: render_buffer(pool, source, output, default)?,
                using_fallback: true,
            })
        }
        Err(error) => Err(error),
    }
}

fn ensure_request_active(deadline: Instant) -> Result<()> {
    ensure!(
        Instant::now() < deadline,
        "Deskpaper renderer request expired before the settings could be applied"
    );
    Ok(())
}

impl OutputSpec {
    fn pixel_size(&self) -> Result<(u32, u32)> {
        let scale = self.scale.max(1) as u32;
        let width = self
            .size
            .0
            .checked_mul(scale)
            .context("scaled output is too wide")?;
        let height = self
            .size
            .1
            .checked_mul(scale)
            .context("scaled output is too tall")?;
        wallpaper::check_size(width, height)?;
        Ok((width, height))
    }
}

fn render_buffer(
    pool: &mut SlotPool,
    source: &mut SourceImage,
    output: &OutputSpec,
    settings: &WallpaperSettings,
) -> Result<Option<Buffer>> {
    let Some(path) = &settings.wallpaper else {
        return Ok(None);
    };
    let (width, height) = output.pixel_size()?;
    let image = source.load(path)?;
    let image = wallpaper::layout(image, width, height, settings.scale)?;
    let background = settings.background.rgb();
    let (buffer, canvas) = pool
        .create_buffer(
            width as i32,
            height as i32,
            width as i32 * 4,
            wl_shm::Format::Xrgb8888,
        )
        .context("allocate a Wayland wallpaper buffer")?;
    for (dst, src) in canvas.as_chunks_mut::<4>().0.iter_mut().zip(image.pixels()) {
        let alpha = u16::from(src[3]);
        let [r, g, b] = std::array::from_fn(|index| {
            ((u16::from(src[index]) * alpha + u16::from(background[index]) * (255 - alpha)) / 255)
                as u8
        });
        *dst = u32::from_be_bytes([0xff, r, g, b]).to_ne_bytes();
    }
    Ok(Some(buffer))
}

impl Output {
    fn present(&mut self, prepared: PreparedSurface) -> Result<()> {
        let surface = self.layer.wl_surface();
        if let Some(buffer) = prepared.buffer {
            surface.set_buffer_scale(self.scale);
            buffer
                .attach_to(surface)
                .context("attach the wallpaper buffer")?;
            surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
            surface.commit();
            self.mapped = true;
        } else if self.mapped {
            surface.attach(None, 0, 0);
            surface.commit();
            // A null buffer resets layer-shell state. Ask for a fresh configure
            // before attaching any later wallpaper on this output.
            self.mapped = false;
            self.size = (0, 0);
            configure_layer(&self.layer);
        }
        self.using_fallback = prepared.using_fallback;
        self.dirty = false;
        Ok(())
    }
}

fn configure_layer(layer: &LayerSurface) {
    layer.set_anchor(Anchor::all());
    layer.set_size(0, 0);
    layer.set_exclusive_zone(-1);
    layer.set_keyboard_interactivity(KeyboardInteractivity::None);
    layer.commit();
}

impl OutputHandler for Renderer {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        let surface = self.compositor.create_surface(qh);
        let region = match Region::new(&self.compositor) {
            Ok(region) => region,
            Err(err) => {
                eprintln!("deskpaper: create an empty input region: {err}");
                surface.destroy();
                return;
            }
        };
        surface.set_input_region(Some(region.wl_region()));
        let layer = self.layer_shell.create_layer_surface(
            qh,
            surface,
            Layer::Background,
            Some("deskpaper"),
            Some(&output),
        );
        configure_layer(&layer);
        let info = self.outputs.info(&output);
        let scale = info.as_ref().map_or(1, |info| info.scale_factor.max(1));
        self.backgrounds.push(Output {
            output,
            layer,
            name: info.and_then(|info| info.name),
            size: (0, 0),
            scale,
            mapped: false,
            using_fallback: false,
            dirty: true,
        });
        self.output_revision += 1;
    }

    fn update_output(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        if let Some(index) = self
            .backgrounds
            .iter()
            .position(|background| background.output == output)
            && let Some(info) = self.outputs.info(&output)
            && self.backgrounds[index].name != info.name
        {
            self.backgrounds[index].name = info.name;
            self.redraw(index);
        }
    }

    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.backgrounds
            .retain(|background| background.output != output);
        self.output_revision += 1;
    }
}

impl LayerShellHandler for Renderer {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.backgrounds.retain(|output| &output.layer != layer);
        self.output_revision += 1;
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        if let Some(index) = self
            .backgrounds
            .iter()
            .position(|output| &output.layer == layer)
        {
            self.backgrounds[index].size = configure.new_size;
            self.redraw(index);
        }
    }
}

impl CompositorHandler for Renderer {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        factor: i32,
    ) {
        if let Some(index) = self
            .backgrounds
            .iter()
            .position(|output| output.layer.wl_surface() == surface)
        {
            self.backgrounds[index].scale = factor.max(1);
            self.redraw(index);
        }
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl ShmHandler for Renderer {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Renderer {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}

delegate_dispatch2!(Renderer);
delegate_registry!(Renderer);

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn apply_validates_changed_wallpapers_even_for_disconnected_outputs() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("disconnected.png");
        let saved = Config::default();
        let mut selection = saved.clone();
        selection.set_settings(
            Some("DP-2"),
            WallpaperSettings {
                wallpaper: Some(path.clone()),
                ..WallpaperSettings::default()
            },
        );
        let mut source = SourceImage::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        assert!(validate_changes(&mut source, &saved, &selection, deadline).is_err());
        RgbaImage::new(1, 1).save(&path)?;
        validate_changes(&mut source, &saved, &selection, deadline)
    }

    #[test]
    fn restore_can_keep_a_valid_default_when_an_override_is_missing() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let default_path = directory.path().join("default.png");
        let override_path = directory.path().join("override.png");
        RgbaImage::new(1, 1).save(&default_path)?;
        let mut selection = Config {
            wallpaper: Some(default_path.clone()),
            ..Config::default()
        };
        selection.set_settings(
            Some("DP-2"),
            WallpaperSettings {
                wallpaper: Some(override_path),
                ..WallpaperSettings::default()
            },
        );
        let outputs = [OutputSpec {
            name: Some("DP-2".into()),
            size: (32, 32),
            scale: 1,
            using_fallback: false,
        }];
        let mut source = SourceImage::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        validate_restore(&mut source, &selection, &outputs, deadline)?;
        std::fs::remove_file(default_path)?;
        assert!(
            validate_restore(&mut SourceImage::default(), &selection, &outputs, deadline).is_err()
        );
        Ok(())
    }
}
