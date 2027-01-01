//! 唱片：黑胶纹路、旋转的封面和进度环。

use std::rc::Rc;

use crate::{
    VisualError,
    color::mix,
    gl::{Canvas, Gl, Mesh, Program, Texture, Uniform},
    layers::DISC_CENTER,
    palette::Palette,
};

/// 画布的半边长，容得下进度环。
const HALF: f32 = 432.0;

const VERTEX: &str = "
attribute vec2 a;
varying vec2 p;
uniform float half_size;
void main() { p = vec2(a.x, -a.y) * half_size; gl_Position = vec4(a, 0., 1.); }";

const FRAGMENT: &str = "
varying vec2 p;
uniform sampler2D before, after;
uniform vec3 disc, deep;
uniform vec2 turn;
uniform float fade, progress, pop, beat, pixel;
const float TAU = 6.2831853;
float inside(float d, float r) { return clamp((r - d) / pixel + .5, 0., 1.); }
// 从正上方顺时针的角度
float clockwise(vec2 q) { float a = atan(q.x, -q.y); return a < 0. ? a + TAU : a; }
float peak(float a, float from, float top, float to) {
  return clamp(min((a - from) / (top - from), (to - a) / (to - top)), 0., 1.);
}
void main() {
  float r = length(p);
  if (r > 429.) { gl_FragColor = vec4(1., 1., 1., 0.); return; }
  if (r > 418.) {
    float stroke = inside(abs(r - 424.), 4.), angle = progress * TAU, lit = clockwise(p) <= angle ? 1. : 0.;
    vec2 tip = vec2(sin(angle), -cos(angle)) * 424.;
    float ends = max(inside(distance(p, tip), 4.), inside(distance(p, vec2(0., -424.)), 4.));
    float filled = progress > 0. ? max(stroke * lit, ends) : 0.;
    float track = stroke * .55 * (1. - filled);
    float shown = filled + track;
    gl_FragColor = vec4(shown > 0. ? (deep * filled + track) / shown : vec3(1.), shown);
    return;
  }
  float d = r / (pop * (1. + beat * .004)), c = r / pop;
  float body = inside(d, 392.);
  vec3 color = disc;
  if (c > 280.) {
    float groove = abs(mod(d, 8.) - .75);
    color = mix(color, vec3(.078, .157, .125), .1 * clamp((.75 - groove) / pixel + .5, 0., 1.));
    float a = mod(clockwise(p) * 57.29578 - 20. + 360., 360.);
    color = mix(color, vec3(1.), max(.85 * peak(a, 0., 28., 62.), .75 * peak(a, 180., 212., 246.)));
    color = mix(color, vec3(1.), .8 * inside(abs(d - 391.), 1.));
  }
  if (c < 283.) {
    vec2 q = p / pop, uv = vec2(q.x * turn.x + q.y * turn.y, q.y * turn.x - q.x * turn.y) / 564. + .5;
    vec3 cover = texture2D(after, uv).rgb;
    if (fade < 1.) cover = mix(texture2D(before, uv).rgb, cover, fade);
    color = mix(color, cover, inside(c, 282.));
    if (r < 18.) {
      vec3 hole = disc * (1. - .18 * smoothstep(13., 17., distance(p, vec2(0., 3.))) * step(p.y, 2.));
      color = mix(color, hole, inside(r, 16.));
    }
  }
  gl_FragColor = vec4(color, body);
}";

pub(crate) struct Scene<'a> {
    pub old: &'a Palette,
    pub new: &'a Palette,
    /// 配色变化了多少。
    pub tint: f32,
    /// 新封面显现了多少。
    pub fade: f32,
    /// 整体大小，换歌时略微收缩。
    pub pop: f32,
    /// 度。
    pub angle: f32,
    /// 播放进度，0 到 1。
    pub progress: f32,
    pub beat: f32,
}

pub(crate) struct Disc {
    pub canvas: Canvas,
    program: Program,
    quad: Mesh,
    covers: [Texture; 2],
    pixel: f32,
}

impl Disc {
    /// `scale` 是每个设计单位对应的像素数。
    pub fn new(gl: &Rc<Gl>, scale: f32, cover: Texture) -> Result<Self, VisualError> {
        let size = (HALF * 2.0 * scale).round() as u32;
        Ok(Self {
            canvas: Canvas::new(gl, size, size)?,
            program: Program::new(gl, VERTEX, FRAGMENT, &[("a", 2)])?,
            quad: Mesh::full(gl)?,
            covers: [Texture::new(gl, 1, 1, Some(&[255; 4]))?, cover],
            pixel: 1.0 / scale,
        })
    }

    pub fn change_cover(&mut self, cover: Texture) {
        self.covers.swap(0, 1);
        self.covers[1] = cover;
    }

    pub fn draw(&mut self, scene: &Scene<'_>) {
        let (sin, cos) = scene.angle.to_radians().sin_cos();
        self.canvas.begin();
        self.covers[0].bind(0);
        self.covers[1].bind(1);
        self.program.set(&[
            ("half_size", Uniform::Number(HALF)),
            ("before", Uniform::Unit(0)),
            ("after", Uniform::Unit(1)),
            ("disc", Uniform::Color(mix(scene.old.disc, scene.new.disc, scene.tint))),
            ("deep", Uniform::Color(mix(scene.old.deep, scene.new.deep, scene.tint))),
            ("turn", Uniform::Pair([cos, sin])),
            ("fade", Uniform::Number(scene.fade)),
            ("progress", Uniform::Number(scene.progress.clamp(0.0, 1.0))),
            ("pop", Uniform::Number(scene.pop)),
            ("beat", Uniform::Number(scene.beat)),
            ("pixel", Uniform::Number(self.pixel)),
        ]);
        self.program.draw(&self.quad, usize::MAX);
    }
}

pub(crate) const AREA: super::Area = [DISC_CENTER[0] - HALF, DISC_CENTER[1] - HALF, HALF * 2.0, HALF * 2.0];
