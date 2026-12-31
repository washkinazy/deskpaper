use std::{
    path::{Path, PathBuf},
    time::Instant,
};

use anyhow::{Context, Result, ensure};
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
}

struct Renderer {
    registry: RegistryState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    pool: SlotPool,
    backgrounds: Vec<Output>,
    selection: Config,
    source: SourceImage,
    config_path: PathBuf,
}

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
    let selection = config::load(&config_path).unwrap_or_else(|err| {
        eprintln!("deskpaper: restore wallpaper: {err:#}");
        Config::default()
    });
    let mut state = Renderer {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &handle),
        compositor: CompositorState::bind(&globals, &handle)
            .context("bind the Wayland compositor")?,
        layer_shell: LayerShell::bind(&globals, &handle).context("bind Wayland layer shell")?,
        pool: SlotPool::new(4096, &shm).context("allocate wallpaper buffer pool")?,
        shm,
        backgrounds: Vec::new(),
        selection,
        source: SourceImage::default(),
        config_path,
    };
    let mut event_loop: EventLoop<Renderer> =
        EventLoop::try_new().context("start the renderer event loop")?;
    let (sender, requests) = channel::channel::<Request>();
    event_loop
        .handle()
        .insert_source(requests, |event, _, renderer| {
            if let channel::Event::Msg(request) = event {
                let result = renderer.update(request.update, request.deadline);
                let _ = request.reply.send(result);
            }
        })
        .map_err(|err| anyhow::anyhow!("listen for wallpaper updates: {err}"))?;
    WaylandSource::new(conn, queue)
        .insert(event_loop.handle())
        .map_err(|err| anyhow::anyhow!("listen for Wayland events: {err}"))?;
    instance.listen(sender)?;
    event_loop
        .run(None, &mut state, |_| {})
        .context("dispatch wallpaper events")
}

impl Renderer {
    fn update(&mut self, update: Update, deadline: Instant) -> Result<()> {
        ensure_request_active(deadline)?;
        let saved: Config = config::load(&self.config_path)?;
        let selection = match update {
            Update::Restore => return self.restore(saved, deadline),
            Update::Select(path) => Config {
                wallpaper: Some(path),
                ..saved.clone()
            },
            Update::Apply(selection) => Config {
                outputs: saved.outputs.clone(),
                ..selection
            },
            Update::ApplySettings(selection) => {
                ensure!(
                    selection.wallpaper.is_some()
                        && selection.wallpaper == self.selection.wallpaper
                        && selection.wallpaper == saved.wallpaper,
                    "the current wallpaper changed. Reopen Deskpaper to edit its settings"
                );
                Config {
                    outputs: saved.outputs.clone(),
                    ..selection
                }
            }
            Update::ApplyLayout { expected, next } => {
                ensure!(
                    saved == expected,
                    "the saved wallpapers changed. Reopen Deskpaper to edit them"
                );
                next
            }
        };
        self.apply(&saved, selection, deadline)
    }

    fn restore(&mut self, saved: Config, deadline: Instant) -> Result<()> {
        let mut source = SourceImage::default();
        let mut error = None;
        let default = saved
            .wallpaper
            .as_ref()
            .filter(|_| !self.backgrounds.is_empty());
        let overrides = self.backgrounds.iter().filter_map(|output| {
            saved
                .outputs
                .get(output.name.as_deref()?)?
                .wallpaper
                .as_ref()
        });
        let paths = default.into_iter().chain(overrides);
        for path in paths {
            ensure_request_active(deadline)?;
            match source.load(path) {
                Ok(_) => {
                    error = None;
                    break;
                }
                Err(err) => {
                    error.get_or_insert(err);
                }
            }
        }
        if let Some(err) = error {
            return Err(err)
                .context("none of the wallpapers for connected displays could be loaded");
        }
        ensure_request_active(deadline)?;
        self.selection = saved;
        self.source = source;
        for index in 0..self.backgrounds.len() {
            self.draw(index);
        }
        Ok(())
    }

    fn apply(&mut self, saved: &Config, selection: Config, deadline: Instant) -> Result<()> {
        ensure_request_active(deadline)?;
        let mut source = SourceImage::default();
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

        // Prepare every affected surface before saving. A bad image or buffer
        // allocation leaves all existing surfaces and the saved settings alone.
        let default = selection.settings(None);
        let default_changed = default != self.selection.settings(None);
        let buffers: Vec<_> = self
            .backgrounds
            .iter()
            .enumerate()
            .filter(|(_, output)| output.size.0 != 0 && output.size.1 != 0)
            .filter_map(|(index, output)| {
                let name = output.name.as_deref();
                let settings = selection.settings(name);
                if settings != self.selection.settings(name) {
                    Some((index, output, settings, false))
                } else if output.using_fallback && default_changed {
                    Some((index, output, default.clone(), true))
                } else {
                    None
                }
            })
            .map(|(index, output, settings, using_fallback)| {
                ensure_request_active(deadline)?;
                render_buffer(&mut self.pool, &mut source, output, &settings)
                    .map(|buffer| (index, buffer, using_fallback))
            })
            .collect::<Result<_>>()?;

        ensure_request_active(deadline)?;
        config::write(&self.config_path, &selection)?;
        for (index, buffer, using_fallback) in buffers {
            let output = &mut self.backgrounds[index];
            output.present(buffer.as_ref())?;
            output.using_fallback = using_fallback;
        }
        self.selection = selection;
        if source.path.is_some() {
            self.source = source;
        }
        Ok(())
    }

    fn draw(&mut self, index: usize) {
        let output = &mut self.backgrounds[index];
        if output.size.0 == 0 || output.size.1 == 0 {
            return;
        }
        let default = self.selection.settings(None);
        let override_settings = output
            .name
            .as_deref()
            .and_then(|name| self.selection.outputs.get(name))
            .filter(|settings| settings.wallpaper.is_some());
        let mut buffer = render_buffer(
            &mut self.pool,
            &mut self.source,
            output,
            override_settings.unwrap_or(&default),
        );
        let using_fallback = buffer.is_err() && override_settings.is_some();
        if let Err(error) = &buffer
            && override_settings.is_some()
        {
            if let Some(name) = &output.name {
                eprintln!("deskpaper: render wallpaper for {name}: {error:#}");
            }
            buffer = render_buffer(&mut self.pool, &mut self.source, output, &default);
        }
        match buffer.and_then(|buffer| output.present(buffer.as_ref())) {
            Ok(()) => output.using_fallback = using_fallback,
            Err(error) => eprintln!("deskpaper: render wallpaper: {error:#}"),
        }
    }
}

fn ensure_request_active(deadline: Instant) -> Result<()> {
    ensure!(
        Instant::now() < deadline,
        "Deskpaper renderer request expired before the settings could be applied"
    );
    Ok(())
}

fn render_buffer(
    pool: &mut SlotPool,
    source: &mut SourceImage,
    output: &Output,
    settings: &WallpaperSettings,
) -> Result<Option<Buffer>> {
    let Some(path) = &settings.wallpaper else {
        return Ok(None);
    };
    let image = source.load(path)?;
    let scale = output.scale.max(1) as u32;
    let width = output
        .size
        .0
        .checked_mul(scale)
        .context("scaled output is too wide")?;
    let height = output
        .size
        .1
        .checked_mul(scale)
        .context("scaled output is too tall")?;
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
    fn present(&mut self, buffer: Option<&Buffer>) -> Result<()> {
        let surface = self.layer.wl_surface();
        if let Some(buffer) = buffer {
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
        });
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
            self.draw(index);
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
    }
}

impl LayerShellHandler for Renderer {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.backgrounds.retain(|output| &output.layer != layer);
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
            self.draw(index);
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
            self.draw(index);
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
