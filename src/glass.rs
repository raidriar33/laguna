//! Liquid glass: panels that bend, blur and light what is painted under them.
//!
//! A panel is one paint callback. It copies the pixels already painted where
//! the panel goes, blurs them at a quarter of their size, and draws them back
//! through a rounded lens: the middle is frosted, the rim refracts what is
//! near it, and a light from the top left glints on the edge. Everything runs
//! on the graphics card, and only when egui paints a frame anyway, so a
//! window at rest costs nothing.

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
        let callback = egui_glow::CallbackFn::new(move |info, painter| {
            paint(self, rect, pointer, &info, painter);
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
        unsafe { renderer.paint(gl, glass, rect, pointer, info) };
    }
}

/// A texture and the framebuffer that draws into it.
#[derive(Clone, Copy)]
struct Target {
    texture: glow::Texture,
    framebuffer: glow::Framebuffer,
}

struct Renderer {
    context: Weak<glow::Context>,
    vertices: glow::VertexArray,
    blur: glow::Program,
    lens: glow::Program,
    /// The pixels under the panel, then two smaller ones to blur between.
    copy: Target,
    half: Target,
    quarter: Target,
    /// The size `copy` is allocated at; the others are 1/2 and 1/4 of it.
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
            let blur = program(gl, &header, BLUR)?;
            let lens = program(gl, &header, LENS)?;
            Ok(Self {
                context: Arc::downgrade(gl),
                vertices: gl.create_vertex_array()?,
                blur,
                lens,
                copy: target(gl)?,
                half: target(gl)?,
                quarter: target(gl)?,
                size: [0, 0],
            })
        }
    }

    unsafe fn paint(
        &mut self,
        gl: &glow::Context,
        glass: Glass,
        rect: Rect,
        pointer: Option<Pos2>,
        info: &egui::PaintCallbackInfo,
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
        unsafe {
            let output = gl.get_parameter_framebuffer(glow::FRAMEBUFFER_BINDING);
            let mut scissor = [0; 4];
            gl.get_parameter_i32_slice(glow::SCISSOR_BOX, &mut scissor);

            self.reserve(gl, width, height);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.copy.texture));
            gl.copy_tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, left, bottom, width, height);

            gl.bind_vertex_array(Some(self.vertices));
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            gl.use_program(Some(self.blur));
            let full = self.size.map(|side| side as f32);
            let used = [width as f32 / full[0], height as f32 / full[1]];
            // Down to a half and a quarter, then back and forth between the
            // two with a widening kernel: wide and smooth for few samples.
            let steps = [
                (self.copy, self.half, 2, 1.0),
                (self.half, self.quarter, 4, 1.0),
                (self.quarter, self.half, 2, 1.0),
                (self.half, self.quarter, 4, 1.6),
                (self.quarter, self.half, 2, 1.6),
                (self.half, self.quarter, 4, 2.2),
            ];
            for (from, to, divide, spread) in steps {
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(to.framebuffer));
                gl.viewport(
                    0,
                    0,
                    (width / divide).max(1),
                    (height / divide).max(1),
                );
                gl.bind_texture(glow::TEXTURE_2D, Some(from.texture));
                self.set2(gl, self.blur, "u_used", used);
                self.set1(gl, self.blur, "u_spread", spread);
                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            }

            gl.bind_framebuffer(glow::FRAMEBUFFER, output);
            gl.viewport(
                viewport.left_px,
                viewport.from_bottom_px,
                viewport.width_px,
                viewport.height_px,
            );
            gl.enable(glow::SCISSOR_TEST);
            gl.scissor(scissor[0], scissor[1], scissor[2], scissor[3]);
            gl.enable(glow::BLEND);
            gl.use_program(Some(self.lens));
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.quarter.texture));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.copy.texture));
            let lens = self.lens;
            gl.uniform_1_i32(gl.get_uniform_location(lens, "u_sharp").as_ref(), 0);
            gl.uniform_1_i32(gl.get_uniform_location(lens, "u_soft").as_ref(), 1);
            self.set2(
                gl,
                lens,
                "u_view",
                [viewport.width_px as f32, viewport.height_px as f32],
            );
            self.set2(
                gl,
                lens,
                "u_size",
                [rect.width() * scale, rect.height() * scale],
            );
            // Where the copied pixels start inside the callback's rectangle.
            self.set2(
                gl,
                lens,
                "u_origin",
                [
                    (left - viewport.left_px) as f32,
                    (bottom - viewport.from_bottom_px) as f32,
                ],
            );
            self.set2(gl, lens, "u_region", [width as f32, height as f32]);
            self.set2(gl, lens, "u_texture", full);
            let radius = glass.radius.min(rect.width().min(rect.height()) / 2.0);
            self.set1(gl, lens, "u_radius", radius * scale);
            self.set1(gl, lens, "u_scale", scale);
            self.set1(gl, lens, "u_bend", glass.bend * scale);
            self.set1(gl, lens, "u_shadow", glass.shadow);
            self.set1(gl, lens, "u_opacity", glass.opacity.clamp(0.0, 1.0));
            let [r, g, b, a] = glass.tint.to_srgba_unmultiplied().map(|v| f32::from(v) / 255.0);
            gl.uniform_4_f32(
                gl.get_uniform_location(lens, "u_tint").as_ref(),
                r,
                g,
                b,
                a,
            );
            // From the panel's middle, y up; far away when there is none.
            let pointer = pointer.map_or([1e6, 1e6], |pos| {
                let offset = (pos - rect.center()) * scale;
                [offset.x, -offset.y]
            });
            self.set2(gl, lens, "u_pointer", pointer);
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);

            // egui restores its own program, buffers and blending after a
            // callback; the second texture unit is ours to leave empty.
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.active_texture(glow::TEXTURE0);
        }
    }

    unsafe fn set1(&self, gl: &glow::Context, program: glow::Program, name: &str, value: f32) {
        unsafe { gl.uniform_1_f32(gl.get_uniform_location(program, name).as_ref(), value) };
    }

    unsafe fn set2(&self, gl: &glow::Context, program: glow::Program, name: &str, [x, y]: [f32; 2]) {
        unsafe { gl.uniform_2_f32(gl.get_uniform_location(program, name).as_ref(), x, y) };
    }

    /// Makes the textures hold `width` by `height` pixels.
    unsafe fn reserve(&mut self, gl: &glow::Context, width: i32, height: i32) {
        if self.size[0] >= width && self.size[1] >= height {
            return;
        }
        let up = |side: i32| (side + STEP - 1) / STEP * STEP;
        self.size = [self.size[0].max(up(width)), self.size[1].max(up(height))];
        for (target, divide) in [(self.copy, 1), (self.half, 2), (self.quarter, 4)] {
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

void main() {
    vec2 p = (v_at - 0.5) * u_view;
    float s = u_scale;
    float d = box(p);
    float depth = max(-d / s, 0.0);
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

    // Subtle vertical lighting across the body.
    float height = clamp(p.y / u_size.y + 0.5, 0.0, 1.0);
    color += vec3(0.011, 0.015, 0.021) * height;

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

    // Static screen-space dithering.
    float grain = fract(52.9829189 * fract(
        dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715))
    ));

    color += (grain - 0.5) / 255.0;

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
