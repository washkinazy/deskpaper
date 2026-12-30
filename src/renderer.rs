use std::path::{Path, PathBuf};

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
    config,
    session::{Instance, Request},
    wallpaper,
};

struct Output {
    output: wl_output::WlOutput,
    layer: LayerSurface,
    size: (u32, u32),
    scale: i32,
}

struct Renderer {
    registry: RegistryState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    pool: SlotPool,
    backgrounds: Vec<Output>,
    image: Option<RgbaImage>,
    config_path: PathBuf,
}

pub fn run(config_path: PathBuf, mut instance: Instance<'_>) -> Result<()> {
    let conn = Connection::connect_to_env().context("connect to Wayland")?;
    let (globals, queue) = registry_queue_init(&conn).context("read Wayland globals")?;
    let handle = queue.handle();
    let shm = Shm::bind(&globals, &handle).context("bind Wayland shared memory")?;
    let mut state = Renderer {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &handle),
        compositor: CompositorState::bind(&globals, &handle)
            .context("bind the Wayland compositor")?,
        layer_shell: LayerShell::bind(&globals, &handle).context("bind Wayland layer shell")?,
        pool: SlotPool::new(4096, &shm).context("allocate wallpaper buffer pool")?,
        shm,
        backgrounds: Vec::new(),
        image: None,
        config_path,
    };
    if let Err(err) = state.update(None) {
        eprintln!("veil: restore wallpaper: {err:#}");
    }

    let mut event_loop: EventLoop<Renderer> =
        EventLoop::try_new().context("start the renderer event loop")?;
    let (sender, requests) = channel::channel::<Request>();
    event_loop
        .handle()
        .insert_source(requests, |event, _, renderer| {
            if let channel::Event::Msg(request) = event {
                let result = renderer.update(request.wallpaper);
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
    fn update(&mut self, selection: Option<PathBuf>) -> Result<()> {
        let path = match &selection {
            Some(path) => Some(path.clone()),
            None => config::load::<config::Config>(&self.config_path)?.wallpaper,
        };
        let Some(path) = path else { return Ok(()) };
        ensure!(path.is_absolute(), "wallpaper path must be absolute");
        let image = wallpaper::load(Path::new(&path))?;

        let buffers: Vec<_> = self
            .backgrounds
            .iter()
            .filter(|output| output.size.0 != 0 && output.size.1 != 0)
            .map(|output| {
                make_buffer(&mut self.pool, output, &image).map(|buffer| (output, buffer))
            })
            .collect::<Result<_>>()?;

        if selection.is_some() {
            config::save(&self.config_path, path)?;
        }
        for (output, buffer) in buffers {
            attach(output, &buffer)?;
        }
        self.image = Some(image);
        Ok(())
    }

    fn draw(&mut self, index: usize) {
        let output = &self.backgrounds[index];
        if output.size.0 == 0 || output.size.1 == 0 {
            return;
        }
        if let Some(image) = &self.image {
            let result = make_buffer(&mut self.pool, output, image)
                .and_then(|buffer| attach(output, &buffer));
            if let Err(err) = result {
                eprintln!("veil: render wallpaper: {err:#}");
            }
        }
    }
}

fn make_buffer(pool: &mut SlotPool, output: &Output, image: &RgbaImage) -> Result<Buffer> {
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
    let image = wallpaper::fill(image, width, height)?;
    let (buffer, canvas) = pool
        .create_buffer(
            width as i32,
            height as i32,
            width as i32 * 4,
            wl_shm::Format::Xrgb8888,
        )
        .context("allocate a Wayland wallpaper buffer")?;
    for (dst, src) in canvas.as_chunks_mut::<4>().0.iter_mut().zip(image.pixels()) {
        // Composite transparent pixels over black and write the Wayland XRGB byte order.
        let alpha = u16::from(src[3]);
        let channel = |index: usize| (u16::from(src[index]) * alpha / 255) as u8;
        *dst = [channel(2), channel(1), channel(0), 0xff];
    }
    Ok(buffer)
}

fn attach(output: &Output, buffer: &Buffer) -> Result<()> {
    let surface = output.layer.wl_surface();
    surface.set_buffer_scale(output.scale);
    buffer
        .attach_to(surface)
        .context("attach the wallpaper buffer")?;
    surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
    surface.commit();
    Ok(())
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
                eprintln!("veil: create an empty input region: {err}");
                surface.destroy();
                return;
            }
        };
        surface.set_input_region(Some(region.wl_region()));
        let layer = self.layer_shell.create_layer_surface(
            qh,
            surface,
            Layer::Background,
            Some("veil"),
            Some(&output),
        );
        layer.set_anchor(Anchor::all());
        layer.set_size(0, 0);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        let scale = self
            .outputs
            .info(&output)
            .map_or(1, |info| info.scale_factor.max(1));
        self.backgrounds.push(Output {
            output,
            layer,
            size: (0, 0),
            scale,
        });
    }

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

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
