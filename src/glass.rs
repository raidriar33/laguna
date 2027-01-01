//! Liquid glass: panels that bend, blur and light what is painted under them.
//!
//! A panel is one paint callback. It copies the pixels already painted where
//! the panel goes, blurs them at a quarter of their size, and draws them back
//! through a rounded lens: the middle is frosted, the rim refracts what is
//! near it, and a light from the top left glints on the edge. Everything runs
//! on the graphics card, and only when egui paints a frame anyway, so a
//! window at rest costs nothing. A panel that stands right on the window's
//! backdrop keeps its blur until the backdrop changes.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use eframe::egui_glow::{self, ShaderVersion};
use eframe::glow::{self, HasContext as _};
use egui::{Color32, Pos2, Rect, Shape};

use crate::settings::InterfaceStyle;

/// Room around a panel for its shadow, in points.
const SHADOW: f32 = 26.0;

/// The corners of a panel in the flat looks, in points.
pub const FLAT_RADIUS: f32 = 8.0;
/// How solid a matte panel is at least, so text under one does not disturb.
const MATTE_ALPHA: u8 = 214;

/// Set once this computer's OpenGL turned the shaders down; panels are then
/// plain translucent cards.
static UNAVAILABLE: AtomicBool = AtomicBool::new(false);

/// The look the panels of `ctx` are painted in, Liquid until one is set.
pub fn style(ctx: &egui::Context) -> InterfaceStyle {
    ctx.data(|data| data.get_temp(egui::Id::unique("interface-style")))
        .unwrap_or_default()
}

pub fn set_style(ctx: &egui::Context, style: InterfaceStyle) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique("interface-style"), style));
}

/// How one panel looks.
#[derive(Clone, Copy, Debug)]
pub struct Glass {
    /// Corner radius, in points.
    pub radius: f32,
    /// The colour mixed into the glass; its alpha is how much of it.
    pub tint: Color32,
    /// How far the rim bends what is under it, in points.
    pub bend: f32,
    /// The strength of the shadow under the panel, from 0 to 1.
    pub shadow: f32,
    /// What fills the panel in the looks without glass, and its edge.
    pub solid: Color32,
    pub outline: Color32,
    /// How visible the whole panel is, for fades.
    pub opacity: f32,
    /// Names a panel that stands right on the window's backdrop, whose
    /// blurred pixels can then be kept while the backdrop stays the same.
    pub still: Option<&'static str>,
}

/// What the window's backdrop was painted from in this pass, with every still
/// panel painted over it since.
#[derive(Clone, Copy)]
struct Ground {
    key: u64,
    pass: u64,
}

fn hash(parts: impl std::hash::Hash) -> u64 {
    use std::hash::{DefaultHasher, Hasher as _};
    let mut hasher = DefaultHasher::new();
    parts.hash(&mut hasher);
    hasher.finish()
}

fn rect_bits(rect: Rect) -> [u32; 4] {
    [rect.min.x, rect.min.y, rect.max.x, rect.max.y].map(f32::to_bits)
}

/// Says what the backdrop of this pass looks like: two with the same `look`
/// are the same pixels. `None` when something else covers it, so that no
/// panel keeps what it saw.
pub fn set_ground(ctx: &egui::Context, look: Option<u64>) {
    let id = egui::Id::unique("glass-ground");
    let ground = look.map(|look| Ground {
        key: hash((
            look,
            rect_bits(ctx.content_rect()),
            ctx.pixels_per_point().to_bits(),
            ctx.viewport_id(),
        )),
        pass: ctx.cumulative_pass_nr(),
    });
    ctx.data_mut(|data| data.insert_temp(id, ground));
}

impl Glass {
    /// The glass of `palette`'s panels.
    pub fn panel(palette: &crate::theme::Palette) -> Self {
        let tint = if palette.dark {
            Color32::from_rgba_unmultiplied(11, 20, 34, 96)
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, 150)
        };
        Self {
            radius: 20.0,
            tint,
            bend: 16.0,
            shadow: if palette.dark { 0.28 } else { 0.18 },
            solid: palette.panel,
            outline: palette.outline,
            opacity: 1.0,
            still: None,
        }
    }

    pub fn radius(mut self, radius: f32) -> Self {
        self.radius = radius;
        self
    }

    pub fn tint(mut self, tint: Color32) -> Self {
        self.tint = tint;
        self
    }

    pub fn solid(mut self, solid: Color32) -> Self {
        self.solid = solid;
        self
    }

    /// Keeps the blur of this panel between frames; see [`set_ground`].
    pub fn still(mut self, name: &'static str) -> Self {
        self.still = Some(name);
        self
    }

    /// What is under this panel, when it is known, for the next frame to
    /// compare. Panels painted later stand on this one's shadow as well.
    fn ground(&self, ctx: &egui::Context, rect: Rect) -> Option<(&'static str, u64)> {
        let name = self.still?;
        let pass = ctx.cumulative_pass_nr();
        let id = egui::Id::unique("glass-ground");
        ctx.data_mut(|data| {
            let ground = data.get_temp::<Option<Ground>>(id).flatten()?;
            if ground.pass != pass {
                return None;
            }
            let under = hash((ground.key, rect_bits(rect)));
            let key = hash((
                under,
                self.tint,
                [self.radius, self.bend, self.shadow, self.opacity].map(f32::to_bits),
            ));
            data.insert_temp(id, Some(Ground { key, pass }));
            Some((name, under))
        })
    }

    pub fn opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity;
        self
    }

    /// The shape of a panel filling `rect`. It must be painted after what
    /// should show through it.
    pub fn shape(self, ctx: &egui::Context, rect: Rect) -> Shape {
        if rect.width() < 2.0 || rect.height() < 2.0 {
            return Shape::Noop;
        }
        let plain = |radius: f32, fill: Color32, edge: Color32| {
            Shape::Rect(egui::epaint::RectShape::new(
                rect,
                radius,
                fill.gamma_multiply(self.opacity),
                egui::Stroke::new(1.0, edge.gamma_multiply(self.opacity)),
                egui::StrokeKind::Inside,
            ))
        };
        match style(ctx) {
            InterfaceStyle::Liquid => {}
            InterfaceStyle::Matte => {
                let [r, g, b, a] = self.tint.to_srgba_unmultiplied();
                let fill = Color32::from_rgba_unmultiplied(r, g, b, a.max(MATTE_ALPHA));
                return plain(self.radius.min(14.0), fill, self.outline);
            }
            InterfaceStyle::Classic => {
                return plain(FLAT_RADIUS, self.solid, Color32::TRANSPARENT);
            }
            InterfaceStyle::Black => return plain(FLAT_RADIUS, self.solid, self.outline),
        }
        if UNAVAILABLE.load(Ordering::Relaxed) {
            let [r, g, b, a] = self.tint.to_srgba_unmultiplied();
            let fill = Color32::from_rgba_unmultiplied(r, g, b, a.max(225));
            return Shape::rect_filled(rect, self.radius, fill.gamma_multiply(self.opacity));
        }
        // The rim lights up a little near the pointer. egui paints on
        // pointer movement already, so this asks for no frames of its own.
        let pointer = ctx
            .pointer_latest_pos()
            .filter(|pos| rect.expand(60.0).contains(*pos));
        let ground = self.ground(ctx, rect);
        let callback = egui_glow::CallbackFn::new(move |info, painter| {
            paint(self, rect, pointer, ground, &info, painter);
        });
        Shape::Callback(egui::PaintCallback {
            rect: rect.expand(SHADOW),
            callback: Arc::new(callback),
        })
    }

    /// Paints the panel into `ui`'s layer, its shadow free to leave `ui`.
    pub fn paint(self, ui: &egui::Ui, rect: Rect) {
        let shape = self.shape(ui.ctx(), rect);
        ui.ctx().layer_painter(ui.layer_id()).add(shape);
    }
}

/// The renderer of the OpenGL context in use. A window reopened from the
/// tray has a new context, and with it a new renderer.
static RENDERER: Mutex<Option<Renderer>> = Mutex::new(None);

fn paint(
    glass: Glass,
    rect: Rect,
    pointer: Option<Pos2>,
    ground: Option<(&'static str, u64)>,
    info: &egui::PaintCallbackInfo,
    painter: &egui_glow::Painter,
) {
    if UNAVAILABLE.load(Ordering::Relaxed) {
        return;
    }
    let gl = painter.gl();
    let mut slot = RENDERER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let current = slot
        .as_ref()
        .and_then(|renderer| renderer.context.upgrade())
        .is_some_and(|context| Arc::ptr_eq(&context, gl));
    if !current {
        // The old context took its objects with it.
        match Renderer::new(gl) {
            Ok(renderer) => *slot = Some(renderer),
            Err(error) => {
                log::warn!("Liquid glass is off, plain panels instead: {error}");
                UNAVAILABLE.store(true, Ordering::Relaxed);
                *slot = None;
                return;
            }
        }
    }
    if let Some(renderer) = slot.as_mut() {
        // SAFETY: egui runs callbacks on the thread whose context is current.
        unsafe { renderer.paint(gl, glass, rect, pointer, ground, info, painter.intermediate_fbo()) };
    }
}

/// A texture and the framebuffer that draws into it.
#[derive(Clone, Copy)]
struct Target {
    texture: glow::Texture,
    framebuffer: glow::Framebuffer,
}

/// A program with its uniforms' places looked up once: asking for them by
/// name again costs a call into the driver each, for every panel and frame.
struct Shader<const N: usize> {
    program: glow::Program,
    uniforms: [Option<glow::UniformLocation>; N],
}

impl<const N: usize> Shader<N> {
    unsafe fn new(
        gl: &glow::Context,
        header: &str,
        fragment: &str,
        names: [&str; N],
    ) -> Result<Self, String> {
        unsafe {
            let program = program(gl, header, fragment)?;
            let uniforms = names.map(|name| gl.get_uniform_location(program, name));
            Ok(Self { program, uniforms })
        }
    }
}

struct Renderer {
    context: Weak<glow::Context>,
    vertices: glow::VertexArray,
    shrink: Shader<1>,
    blur: Shader<2>,
    lens: Shader<14>,
    /// For the panels over what moves, which start over in every frame.
    shared: Pane,
    /// The still panels' own, with what each was made from.
    kept: HashMap<&'static str, (Pane, u64)>,
}

/// The pixels under a panel, then two textures at a quarter of the size to
/// blur between. The first of them ends up with the result.
struct Pane {
    copy: Target,
    soft: [Target; 2],
    /// The size `copy` is allocated at; the others are 1/4 of it.
    size: [i32; 2],
}

/// Textures grow in steps, so dragging a panel's edge does not allocate anew
/// for every pixel.
const STEP: i32 = 128;

impl Renderer {
    fn new(gl: &Arc<glow::Context>) -> Result<Self, String> {
        let version = ShaderVersion::get(gl);
        if !version.is_new_shader_interface() {
            return Err(format!("needs OpenGL 3, has {version:?}"));
        }
        let header = format!(
            "{}\n#ifdef GL_ES\nprecision highp float;\n#endif\n",
            version.version_declaration()
        );
        // SAFETY: called with the context current, from a paint callback.
        unsafe {
            let shrink = Shader::new(gl, &header, SHRINK, ["u_used"])?;
            let blur = Shader::new(gl, &header, BLUR, ["u_used", "u_spread"])?;
            let lens = Shader::new(
                gl,
                &header,
                LENS,
                [
                    "u_view", "u_size", "u_origin", "u_region", "u_texture", "u_pointer",
                    "u_radius", "u_scale", "u_bend", "u_shadow", "u_opacity", "u_tint",
                    "u_sharp", "u_soft",
                ],
            )?;
            // The texture units never change.
            gl.use_program(Some(lens.program));
            gl.uniform_1_i32(lens.uniforms[12].as_ref(), 0);
            gl.uniform_1_i32(lens.uniforms[13].as_ref(), 1);
            Ok(Self {
                context: Arc::downgrade(gl),
                vertices: gl.create_vertex_array()?,
                shrink,
                blur,
                lens,
                shared: Pane::new(gl)?,
                kept: HashMap::new(),
            })
        }
    }

    unsafe fn paint(
        &mut self,
        gl: &glow::Context,
        glass: Glass,
        rect: Rect,
        pointer: Option<Pos2>,
        ground: Option<(&'static str, u64)>,
        info: &egui::PaintCallbackInfo,
        output: Option<glow::Framebuffer>,
    ) {
        let screen = info.screen_size_px.map(|side| side as i32);
        let scale = info.pixels_per_point;
        // egui cuts its own viewport to the window, which would move the
        // panel's middle; this is the whole rectangle, off the window or not.
        let viewport = {
            let px = |points: f32| (points * scale).round() as i32;
            let (top, bottom) = (px(info.viewport.top()), px(info.viewport.bottom()));
            let (left, right) = (px(info.viewport.left()), px(info.viewport.right()));
            egui::epaint::ViewportInPixels {
                left_px: left,
                top_px: top,
                from_bottom_px: screen[1] - bottom,
                width_px: right - left,
                height_px: bottom - top,
            }
        };
        // The part of the callback's rectangle that is on the window.
        let left = viewport.left_px.max(0);
        let bottom = viewport.from_bottom_px.max(0);
        let right = (viewport.left_px + viewport.width_px).min(screen[0]);
        let top = (viewport.from_bottom_px + viewport.height_px).min(screen[1]);
        let (width, height) = (right - left, top - bottom);
        if width < 8 || height < 8 {
            return;
        }
        // A still panel needs its pixels read and blurred only once.
        let mut fresh = false;
        if let Some((name, under)) = ground {
            if !self.kept.contains_key(name) {
                // SAFETY: as this function.
                match unsafe { Pane::new(gl) } {
                    Ok(pane) => {
                        self.kept.insert(name, (pane, !under));
                    }
                    Err(error) => log::debug!("A panel's blur is not kept: {error}"),
                }
            }
            if let Some((_, key)) = self.kept.get_mut(name) {
                fresh = std::mem::replace(key, under) == under;
            }
        }
        let pane = match ground.and_then(|(name, _)| self.kept.get_mut(name)) {
            Some((pane, _)) => pane,
            None => &mut self.shared,
        };
        unsafe {
            gl.bind_vertex_array(Some(self.vertices));
            if !fresh {
                pane.reserve(gl, width, height);
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(pane.copy.texture));
                gl.copy_tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, left, bottom, width, height);

                gl.disable(glow::SCISSOR_TEST);
                gl.disable(glow::BLEND);
                let used = [
                    width as f32 / pane.size[0] as f32,
                    height as f32 / pane.size[1] as f32,
                ];
                gl.viewport(0, 0, (width / 4).max(1), (height / 4).max(1));
                // Straight down to a quarter, then back and forth with a widening
                // kernel. All the blurring happens at that size: it is a
                // sixteenth of the pixels, and nothing finer survives it.
                gl.use_program(Some(self.shrink.program));
                gl.uniform_2_f32(self.shrink.uniforms[0].as_ref(), used[0], used[1]);
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(pane.soft[1].framebuffer));
                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
                gl.use_program(Some(self.blur.program));
                gl.uniform_2_f32(self.blur.uniforms[0].as_ref(), used[0], used[1]);
                for (from, to, spread) in [(1, 0, 1.0), (0, 1, 1.4), (1, 0, 1.64)] {
                    gl.bind_framebuffer(glow::FRAMEBUFFER, Some(pane.soft[to].framebuffer));
                    gl.bind_texture(glow::TEXTURE_2D, Some(pane.soft[from].texture));
                    gl.uniform_1_f32(self.blur.uniforms[1].as_ref(), spread);
                    gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
                }

                gl.bind_framebuffer(glow::FRAMEBUFFER, output);
                gl.enable(glow::SCISSOR_TEST);
                let clip = info.clip_rect_in_pixels();
                gl.scissor(clip.left_px, clip.from_bottom_px, clip.width_px, clip.height_px);
                gl.enable(glow::BLEND);
            }
            // egui cut its own to the window.
            gl.viewport(
                viewport.left_px,
                viewport.from_bottom_px,
                viewport.width_px,
                viewport.height_px,
            );
            let full = pane.size.map(|side| side as f32);
            gl.use_program(Some(self.lens.program));
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(pane.soft[0].texture));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(pane.copy.texture));
            let [view, size, origin, region, texture, pointer_at, radius, scale_at, bend, shadow, opacity, tint, ..] =
                &self.lens.uniforms;
            let set1 = |at: &Option<glow::UniformLocation>, value: f32| {
                gl.uniform_1_f32(at.as_ref(), value);
            };
            let set2 = |at: &Option<glow::UniformLocation>, [x, y]: [f32; 2]| {
                gl.uniform_2_f32(at.as_ref(), x, y);
            };
            set2(view, [viewport.width_px as f32, viewport.height_px as f32]);
            set2(size, [rect.width() * scale, rect.height() * scale]);
            // Where the copied pixels start inside the callback's rectangle.
            set2(
                origin,
                [
                    (left - viewport.left_px) as f32,
                    (bottom - viewport.from_bottom_px) as f32,
                ],
            );
            set2(region, [width as f32, height as f32]);
            set2(texture, full);
            set1(
                radius,
                glass.radius.min(rect.width().min(rect.height()) / 2.0) * scale,
            );
            set1(scale_at, scale);
            set1(bend, glass.bend * scale);
            set1(shadow, glass.shadow);
            set1(opacity, glass.opacity.clamp(0.0, 1.0));
            let [r, g, b, a] = glass.tint.to_srgba_unmultiplied().map(|v| f32::from(v) / 255.0);
            gl.uniform_4_f32(tint.as_ref(), r, g, b, a);
            // From the panel's middle, y up; far away when there is none.
            let pointer = pointer.map_or([1e6, 1e6], |pos| {
                let offset = (pos - rect.center()) * scale;
                [offset.x, -offset.y]
            });
            set2(pointer_at, pointer);
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);

            // egui restores its own program, buffers and blending after a
            // callback; the second texture unit is ours to leave empty.
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.active_texture(glow::TEXTURE0);
        }
    }
}

impl Pane {
    unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        unsafe {
            Ok(Self {
                copy: target(gl)?,
                soft: [target(gl)?, target(gl)?],
                size: [0, 0],
            })
        }
    }

    /// Makes the textures hold `width` by `height` pixels.
    unsafe fn reserve(&mut self, gl: &glow::Context, width: i32, height: i32) {
        if self.size[0] >= width && self.size[1] >= height {
            return;
        }
        let up = |side: i32| (side + STEP - 1) / STEP * STEP;
        self.size = [self.size[0].max(up(width)), self.size[1].max(up(height))];
        for (target, divide) in [(self.copy, 1), (self.soft[0], 4), (self.soft[1], 4)] {
            unsafe {
                gl.bind_texture(glow::TEXTURE_2D, Some(target.texture));
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RGBA8 as i32,
                    self.size[0] / divide,
                    self.size[1] / divide,
                    0,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(None),
                );
            }
        }
    }
}

unsafe fn target(gl: &glow::Context) -> Result<Target, String> {
    unsafe {
        let previous = gl.get_parameter_framebuffer(glow::FRAMEBUFFER_BINDING);
        let texture = gl.create_texture()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        for (name, value) in [
            (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
            (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
            (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
            (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
        ] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, name, value as i32);
        }
        let framebuffer = gl.create_framebuffer()?;
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(texture),
            0,
        );
        gl.bind_framebuffer(glow::FRAMEBUFFER, previous);
        Ok(Target {
            texture,
            framebuffer,
        })
    }
}

unsafe fn program(gl: &glow::Context, header: &str, fragment: &str) -> Result<glow::Program, String> {
    unsafe {
        let program = gl.create_program()?;
        for (kind, source) in [
            (glow::VERTEX_SHADER, VERTEX),
            (glow::FRAGMENT_SHADER, fragment),
        ] {
            let shader = gl.create_shader(kind)?;
            gl.shader_source(shader, &format!("{header}{source}"));
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                return Err(gl.get_shader_info_log(shader));
            }
            gl.attach_shader(program, shader);
            gl.delete_shader(shader);
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            return Err(gl.get_program_info_log(program));
        }
        Ok(program)
    }
}

const VERTEX: &str = r"
out vec2 v_at;
void main() {
    vec2 at = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));
    v_at = at;
    gl_Position = vec4(at * 2.0 - 1.0, 0.0, 1.0);
}
";

/// The average of the sixteen pixels a smaller one stands for, in four
/// samples the card blends itself.
const SHRINK: &str = r"
uniform sampler2D u_from;
uniform vec2 u_used;
in vec2 v_at;
out vec4 o_color;
void main() {
    vec2 texel = 1.0 / vec2(textureSize(u_from, 0));
    vec2 low = texel * 0.5;
    vec2 high = u_used - texel * 0.5;
    vec2 at = v_at * u_used;
    vec3 sum = vec3(0.0);
    for (int i = 0; i < 4; i++) {
        vec2 corner = vec2((i & 1) == 0 ? -1.0 : 1.0, i < 2 ? -1.0 : 1.0);
        sum += texture(u_from, clamp(at + corner * texel, low, high)).rgb;
    }
    o_color = vec4(sum / 4.0, 1.0);
}
";

/// Thirteen weighted samples around the pixel, kept inside the part of the
/// texture in use.
const BLUR: &str = r"
uniform sampler2D u_from;
uniform vec2 u_used;
uniform float u_spread;
in vec2 v_at;
out vec4 o_color;
void main() {
    vec2 texel = 1.0 / vec2(textureSize(u_from, 0));
    vec2 low = texel * 0.5;
    vec2 high = u_used - texel;
    vec2 at = v_at * u_used;
    vec2 d = texel * u_spread;
    vec3 sum = texture(u_from, clamp(at, low, high)).rgb * 4.0;
    for (int i = 0; i < 4; i++) {
        vec2 diagonal = vec2((i & 1) == 0 ? -1.0 : 1.0, i < 2 ? -1.0 : 1.0);
        vec2 straight = i < 2 ? vec2(diagonal.x, 0.0) : vec2(0.0, diagonal.x);
        sum += texture(u_from, clamp(at + diagonal * d, low, high)).rgb * 2.0;
        sum += texture(u_from, clamp(at + straight * d * 2.0, low, high)).rgb;
    }
    o_color = vec4(sum / 16.0, 1.0);
}
";

/// The lens. Distances are in pixels, y up, from the panel's middle.
/// Its optics and light were designed with ChatGPT (gpt-6.3-astra).
const LENS: &str = r"
uniform sampler2D u_sharp;
uniform sampler2D u_soft;
uniform vec2 u_view;
uniform vec2 u_size;
uniform vec2 u_origin;
uniform vec2 u_region;
uniform vec2 u_texture;
uniform vec2 u_pointer;
uniform vec4 u_tint;
uniform float u_radius;
uniform float u_scale;
uniform float u_bend;
uniform float u_shadow;
uniform float u_opacity;

in vec2 v_at;
out vec4 o_color;

float box(vec2 p) {
    vec2 q = abs(p) - u_size * 0.5 + u_radius;
    return length(max(q, 0.0))
         + min(max(q.x, q.y), 0.0) - u_radius;
}

vec2 place(vec2 p) {
    vec2 px = p + u_view * 0.5 - u_origin;
    return clamp(px, vec2(0.5), u_region - 0.5) / u_texture;
}

vec2 placeSoft(vec2 p) {
    vec2 px = p + u_view * 0.5 - u_origin;
    vec2 limit = floor(u_region * 0.25) * 4.0 - 2.0;
    return clamp(px, vec2(2.0), limit) / u_texture;
}

float sq(float x) {
    return x * x;
}

float luma(vec3 c) {
    return dot(c, vec3(0.2126, 0.7152, 0.0722));
}

// What the glass makes of the light that comes through it.
vec3 body(vec3 color, vec3 soft, float rim) {
    // Preserve the album's colour without amplifying bright art.
    float grey = luma(color);
    color = clamp(mix(vec3(grey), color, 1.35), 0.0, 1.0);

    float brightness = max(luma(soft), luma(color));
    float bright = smoothstep(0.26, 0.88, brightness);

    // Only dark glass has to hold bright art back from white text.
    float night = 1.0 - step(0.5, luma(u_tint.rgb));
    float tint = mix(u_tint.a, max(u_tint.a, 0.82), bright * night);
    tint *= 1.0 - 0.34 * rim * rim;

    color = mix(color, u_tint.rgb, tint);

    // Compress bright transmitted colours beneath text.
    float peak = max(color.r, max(color.g, color.b));
    float ceiling = 0.30 + 0.19 * rim * rim;
    color *= mix(1.0, min(1.0, ceiling / max(peak, 0.001)), night);
    return color;
}

// Subtle vertical lighting across the body.
vec3 lift(vec2 p) {
    return vec3(0.011, 0.015, 0.021) * clamp(p.y / u_size.y + 0.5, 0.0, 1.0);
}

// Static screen-space dithering.
float dither() {
    float grain = fract(52.9829189 * fract(
        dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715))
    ));
    return (grain - 0.5) / 255.0;
}

void main() {
    vec2 p = (v_at - 0.5) * u_view;
    float s = u_scale;
    float d = box(p);
    float depth = max(-d / s, 0.0);

    // Past the rim the glass is flat: nothing bends, glints or casts a
    // shadow there, and that is most of every panel.
    if (depth > 20.0) {
        vec3 soft = textureLod(u_soft, placeSoft(p), 0.0).rgb;
        vec3 color = body(soft, soft, 0.0) + lift(p) + dither();
        o_color = vec4(clamp(color, 0.0, 1.0), 1.0) * u_opacity;
        return;
    }

    float inside = clamp(0.5 - d, 0.0, 1.0);

    // Ambient and contact shadows.
    float broad = max(box(p + vec2(0.0, 5.0 * s)), 0.0) / s;
    float tight = max(box(p + vec2(0.0, 1.5 * s)), 0.0) / s;

    float shadow = u_shadow * (
        0.68 * exp(-sq(broad / 11.0)) +
        0.32 * exp(-sq(tight / 3.2))
    );

    shadow *= 1.0 - smoothstep(21.0, 26.0, max(d, 0.0) / s);

    if (inside <= 0.0) {
        o_color = vec4(0.0, 0.0, 0.0, shadow * u_opacity);
        return;
    }

    // Analytical outward normal of the rounded rectangle.
    vec2 q = abs(p) - u_size * 0.5 + u_radius;
    vec2 corner = max(q, 0.0);
    float len = length(corner);

    vec2 n = len > 0.001
        ? corner / len
        : (q.x > q.y ? vec2(1.0, 0.0) : vec2(0.0, 1.0));

    n *= sign(p);

    // Rounded optical surface with a flat central region.
    float bevel = min(
        clamp(u_radius / s * 0.70, 10.0, 18.0),
        min(u_size.x, u_size.y) * 0.42 / s
    );

    float t = clamp(depth / bevel, 0.0, 1.0);
    float rim = 1.0 - t;

    // Approximate refraction through a curved interface.
    // The finite grazing slope avoids a harsh outer discontinuity.
    float sinI = 0.96 * rim;
    float cosI = sqrt(max(1.0 - sinI * sinI, 0.0));
    float sinT = sinI / 1.46;
    float cosT = sqrt(max(1.0 - sinT * sinT, 0.0));

    float deflect = sinI * cosT - cosI * sinT;
    float profile = clamp(deflect * 1.86, 0.0, 1.0);
    profile *= smoothstep(0.0, 0.48, rim);

    vec2 shift = -n * u_bend * profile;

    // Dispersion remains confined to the optical rim.
    float dispersion = min(0.85 * s, u_bend * 0.045)
                     * rim * rim;

    vec2 lens = p + shift;
    vec2 split = n * dispersion;

    vec3 soft = textureLod(
        u_soft, placeSoft(p + shift * 0.76), 0.0
    ).rgb;

    vec3 sharp = vec3(
        textureLod(u_sharp, place(lens + split), 0.0).r,
        textureLod(u_sharp, place(lens), 0.0).g,
        textureLod(u_sharp, place(lens - split), 0.0).b
    );

    float clarity = 0.62 * rim * rim;
    vec3 color = mix(soft, sharp, clarity);

    color = body(color, soft, rim);

    // Directional reflection and secondary transmitted light.
    vec2 light = normalize(vec2(-0.58, 0.815));
    float facing = dot(n, light);
    float key = max(facing, 0.0);
    float fill = max(-facing, 0.0);

    float spec = pow(key, 3.0);
    float secondary = pow(fill, 4.0);

    vec2 cursor = (p - u_pointer) / (88.0 * s);
    float hover = exp(-dot(cursor, cursor));

    // Internal occlusion gives the edge physical thickness.
    float inner = exp(-sq((depth - 3.2) / 3.4));
    color *= 1.0 - inner * (0.09 + 0.15 * fill);

    color += lift(p);

    // Narrow specular lip and a wider reflection beneath it.
    float lip = 1.0 - smoothstep(0.12, 1.22, abs(depth - 0.52));
    float sheen = exp(-sq((depth - 1.4) / 2.6));
    float caustic = exp(-sq((depth - 3.8) / 1.65));

    vec3 white = vec3(0.91, 0.965, 1.0);
    vec3 ice = vec3(0.57, 0.87, 1.0);

    vec3 reflection =
        white * lip * (0.055 + 0.36 * spec + 0.12 * secondary)
      + white * sheen * (0.022 + 0.105 * spec)
      + ice * caustic * (0.012 + 0.095 * secondary)
      + ice * hover * (0.22 * lip + 0.055 * sheen);

    // Screen blend keeps glints coloured on bright backgrounds.
    color += (1.0 - color) * reflection;

    color += dither();

    // Premultiplied alpha, including the exterior shadow.
    float alpha = inside + shadow * (1.0 - inside);
    o_color = vec4(clamp(color, 0.0, 1.0) * inside, alpha)
            * u_opacity;
}
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panel_too_small_to_see_paints_nothing() {
        let ctx = egui::Context::default();
        let glass = Glass::panel(&crate::theme::Palette::dark());
        let empty = Rect::from_min_size(Pos2::ZERO, egui::vec2(1.0, 40.0));
        assert!(matches!(glass.shape(&ctx, empty), Shape::Noop));
    }

    #[test]
    fn a_blur_is_kept_only_while_what_is_under_it_stays() {
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(300.0, 400.0));
        let side = Rect::from_min_size(Pos2::new(310.0, 0.0), egui::vec2(200.0, 400.0));
        let panel = |name| Glass::panel(&crate::theme::Palette::dark()).still(name);
        let see = |look, first: Glass| {
            let ctx = egui::Context::default();
            set_ground(&ctx, look);
            (first.ground(&ctx, rect), panel("b").ground(&ctx, side))
        };
        let usual = see(Some(1), panel("a"));
        assert!(usual.0.is_some() && usual.1.is_some());
        assert_eq!(usual, see(Some(1), panel("a")));
        let other = see(Some(2), panel("a"));
        assert!(usual.0 != other.0 && usual.1 != other.1);
        // A neighbour that fades in changes the shadow under the next panel.
        let fading = see(Some(1), panel("a").opacity(0.5));
        assert!(usual.0 == fading.0 && usual.1 != fading.1);
        // Something else covers the backdrop, or it was not painted.
        assert_eq!(see(None, panel("a")), (None, None));
        let ctx = egui::Context::default();
        assert_eq!(panel("a").ground(&ctx, rect), None);
    }

    #[test]
    fn a_panel_asks_for_room_for_its_shadow() {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(300.0, 80.0));
        let shape = Glass::panel(&crate::theme::Palette::dark()).shape(&ctx, rect);
        let Shape::Callback(callback) = shape else {
            panic!("glass is a callback");
        };
        assert_eq!(callback.rect, rect.expand(SHADOW));
    }
}
