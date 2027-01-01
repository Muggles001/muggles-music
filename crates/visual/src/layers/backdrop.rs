//! 背景：随封面变化的柔光、绸带和光点，以及唱片的投影。

use std::rc::Rc;

use crate::{
    VisualError, VisualLevel,
    color::{Rgb, mix},
    gl::{Canvas, Gl, Mesh, Program, Shape, Uniform},
    layers::{Area, DISC_CENTER},
    motion::{ease_in_out, lerp},
    palette::Palette,
};

/// 内容都很柔和，不需要完整分辨率。
const SIZE: [u32; 2] = [1280, 720];
const GLINTS: usize = 15_000;
/// 画面缩小后光点要比同比例更大，才不会变暗。
const GLINT_SIZE: f32 = 0.82;
const SILK_COLUMNS: usize = 200;
const SILK_ROWS: usize = 28;
const SILK_OPACITY: f32 = 0.92;
/// 每块柔光的中心、半径和边缘宽度。
const LIGHTS: [([f32; 2], f32, f32); 5] = [
    ([190.0, 150.0], 450.0, 300.0),
    ([1630.0, 30.0], 450.0, 280.0),
    ([1690.0, 990.0], 430.0, 300.0),
    ([640.0, 1080.0], 380.0, 280.0),
    ([1820.0, 100.0], 260.0, 280.0),
];
const LIGHT_OPACITY: [f32; 5] = [0.9, 0.95, 0.9, 0.7, 0.5];
/// 歌词背后的亮光，让文字更容易看清。
const HALO: Area = [896.0, 330.0, 1000.0, 400.0];
const SHADOW: Area = [0.0, 60.0, 1056.0, 1056.0];

/// 柔光逐顶点计算再插值，比逐像素计算省得多，看不出差别。
const GROUND_VERTEX: &str = "
attribute vec2 a;
varying vec3 color;
uniform float time, beat, reveal;
uniform vec2 center;
uniform vec3 lights[5], old[4], new[4];
uniform vec2 places[5];
vec3 tint(int light, vec3 first, vec3 second, vec3 third) {
  return light == 0 ? first : light == 1 || light == 3 ? third : second;
}
void main() {
  vec2 p = a * vec2(1920., 1080.);
  vec3 before = old[0], after = new[0];
  for (int i = 0; i < 5; i++) {
    float n = float(i);
    vec2 offset = vec2(sin(time * .22 + n * 1.9) * 90., cos(time * .18 + n * 2.4) * 70.);
    float radius = lights[i].x * (1. + beat * .05), edge = lights[i].y;
    float amount = lights[i].z * (1. - smoothstep(radius - edge, radius + edge, distance(p, places[i] + offset)));
    before = mix(before, tint(i, old[1], old[2], old[3]), amount);
    after = mix(after, tint(i, new[1], new[2], new[3]), amount);
  }
  color = mix(before, after, clamp((reveal - distance(p, center)) / 760., 0., 1.));
  gl_Position = vec4(a.x * 2. - 1., 1. - a.y * 2., 0., 1.);
}";

/// 加入极细的噪点，避免缓慢变化的颜色出现条纹。
const GROUND_FRAGMENT: &str = "
varying vec3 color;
float noise(vec2 p) { return fract(52.9829189 * fract(dot(p, vec2(.06711056, .00583715)))); }
void main() { gl_FragColor = vec4(color + (noise(gl_FragCoord.xy) - .5) / 255., 1.); }";

const VEIL_VERTEX: &str = "
attribute vec2 a;
varying vec4 color;
uniform vec4 area, tint;
uniform float core;
void main() {
  float d = distance(a, vec2(.5)) * 2.;
  color = vec4(tint.rgb, 1.) * tint.a * (core < 0. ? clamp(1. - d, 0., 1.) : 1. - smoothstep(core, 1., d));
  vec2 p = (area.xy + a * area.zw) / vec2(1920., 1080.);
  gl_Position = vec4(p.x * 2. - 1., 1. - p.y * 2., 0., 1.);
}";
const VEIL_FRAGMENT: &str = "
varying vec4 color;
void main() { gl_FragColor = color; }";

/// 绸带的曲面。`u` 沿长度方向，`v` 沿宽度方向。
const SURFACE: &str = "
uniform float t, bass, flow;
float n(float u, float v) {
  return sin(u * 5.1 + t * .31) * sin(v * 2.3 - t * .27 + 1.3) * .6 + sin(u * 9.3 - t * .2 + v * 1.7) * .4;
}
vec3 S(float u, float v) {
  float L = 1. - smoothstep(.28, .4, u);
  float M = smoothstep(.27, .4, u) * (1. - smoothstep(.62, .74, u));
  float R = smoothstep(.62, .76, u), q = clamp((u - .62) / .38, 0., 1.);
  float R2 = R * R * (3. - 2. * R), th = 2.65 - q * 3.65, k = n(u, v);
  float z = (sin(u * 7.854 + t * 1.2) * 1.5 + cos(v * 4. - t * .8) * .8 + k * 1.2) / 3.5 * .82
    + M * sin(v * 2.7 + u * 8.2 + t * .55) * .46 + R * sin(q * 3.4 + v * 2.1 - t * .32) * .28;
  float by = 1.16 - u * 2.24, ly = by + L * sin(u * 7. + t * .42) * .08;
  float my = by + M * (sin(u * 4.712 + t * .6) * .12 + cos(v * 3. + t) * .08);
  float x = mix(-1.12 + u * 2.24, .48 + (.43 + v * .06) * cos(th), R2);
  float y = mix(mix(ly, my, M), -.32 + (.4 + v * .05) * sin(th), R2);
  return vec3(x + v * .29 + M * v * sin(u * 7.1 + t * .4) * .13 + k * .018,
    y + v * mix(.28, .17, R2) + k * .018, z * (1. + bass * .1));
}
vec3 NR(float u, float v, vec3 p) {
  vec3 N = normalize(cross(S(u + .004, v) - p, S(u, v + .012) - p));
  return N.z < 0. ? -N : N;
}
float SPEC(vec3 N) { return pow(max(0., dot(N, vec3(.205, .411, .888))), 9.); }
vec4 place(vec3 p) { return vec4(p.x * .94, -p.y * .94, 0., 1.); }
// 经过歌词时变淡，不影响阅读
float clear(vec4 p) {
  vec2 d = (vec2(p.x * 960. + 960., 540. - p.y * 540.) - vec2(1310., 570.)) / vec2(520., 300.);
  return mix(.46, 1., clamp((length(d) - .3) / .7, 0., 1.));
}
";

const SILK_VERTEX: &str = "
attribute vec2 a;
varying vec4 c;
uniform vec3 ca, cb, cy;
void main() {
  float u = a.x, v = a.y;
  vec3 p = S(u, v), N = NR(u, v, p);
  float d = max(0., dot(N, vec3(.363, .727, .582))), rim = pow(1. - abs(N.z), 2.2);
  float li = clamp(SPEC(N) * .8 + rim * .55, 0., 1.);
  float edge = smoothstep(0., .3, 1. - abs(v)) * smoothstep(0., .1, u) * (1. - smoothstep(.9, 1., u));
  gl_Position = place(p);
  float al = (mix(.74, .1, smoothstep(.15, .85, d)) + li * .8) * edge * clear(gl_Position);
  c = vec4(mix(mix(ca, cb, smoothstep(.25, .9, u)), mix(cy, vec3(1.), .6), li), al);
}";
const SILK_FRAGMENT: &str = "
varying vec4 c;
uniform float alpha;
float h(vec2 p) { return fract(52.9829189 * fract(dot(p, vec2(.06711056, .00583715)))); }
void main() {
  float m = c.a * alpha;
  gl_FragColor = vec4(c.rgb * m, m) + (h(gl_FragCoord.xy) - .5) / 255. * step(.002, m);
}";

/// 光点沿绸面流动，少量离开绸面飘散，只在受光处亮起。
const GLINT_VERTEX: &str = "
attribute vec4 a;
varying float va;
uniform float px;
void main() {
  float u = fract(a.x + flow * (.7 + a.z * .6)), v = a.y * (1. + .25 * step(.8, a.w));
  vec3 p = S(u, v), N = NR(u, v, p);
  float rim = pow(1. - abs(N.z), 2.2), li = clamp(SPEC(N) * .9 + rim * .7, 0., 1.);
  float far = step(.86, a.w);
  p.xy += far * vec2(sin(a.w * 91. + t * .23), cos(a.w * 57. + t * .19)) * .07;
  float tw = .72 + .28 * sin(t * 1.3 + a.w * 40.);
  gl_Position = place(p);
  va = (mix(.3, 1., li * sqrt(li)) + far * .34) * tw * smoothstep(0., .4, 1.25 - abs(v))
    * smoothstep(0., .08, u) * (1. - smoothstep(.9, 1., u)) * clear(gl_Position);
  gl_PointSize = px * (mix(2.6, 6., li) + far * 1.8 * fract(a.w * 13.)) * (1. + bass * .14);
}";
const GLINT_FRAGMENT: &str = "
varying float va;
uniform vec3 cy;
uniform float alpha;
void main() {
  float d = length(gl_PointCoord - .5), m = (1. - smoothstep(.12, .5, d)) * va * alpha;
  gl_FragColor = vec4(mix(cy, vec3(1.), .75) * m, m * .9);
}";

/// 背景此刻的样子。
pub(crate) struct Scene<'a> {
    pub level: VisualLevel,
    /// 秒。
    pub time: f32,
    pub beat: f32,
    pub old: &'a Palette,
    pub new: &'a Palette,
    /// 新配色铺开了多少。
    pub swap: f32,
}

pub(crate) struct Backdrop {
    gl: Rc<Gl>,
    pub canvas: Canvas,
    grid: Mesh,
    ground: Program,
    veil: Program,
    silk: (Program, Mesh),
    glints: (Program, Mesh),
}

impl Backdrop {
    pub fn new(gl: &Rc<Gl>) -> Result<Self, VisualError> {
        let with_surface = |vertex: &str| format!("{SURFACE}{vertex}");
        Ok(Self {
            gl: gl.clone(),
            canvas: Canvas::new(gl, SIZE[0], SIZE[1])?,
            grid: Mesh::new(gl, Shape::Triangles, &grid(64, 36))?,
            ground: Program::new(gl, GROUND_VERTEX, GROUND_FRAGMENT, &[("a", 2)])?,
            veil: Program::new(gl, VEIL_VERTEX, VEIL_FRAGMENT, &[("a", 2)])?,
            silk: (
                Program::new(gl, &with_surface(SILK_VERTEX), SILK_FRAGMENT, &[("a", 2)])?,
                Mesh::new(gl, Shape::Triangles, &silk())?,
            ),
            glints: (
                Program::new(gl, &with_surface(GLINT_VERTEX), GLINT_FRAGMENT, &[("a", 4)])?,
                Mesh::new(gl, Shape::Points, &glints())?,
            ),
        })
    }

    pub fn draw(&mut self, scene: &Scene<'_>) {
        let swapped = ease_in_out(scene.swap);
        self.canvas.begin();
        self.draw_ground(scene, swapped);
        self.gl.blend(true);
        let (old, new) = (scene.old, scene.new);
        if scene.level > VisualLevel::Basic {
            let surface = [
                ("t", Uniform::Number(scene.time + 3.0)),
                ("bass", Uniform::Number(scene.beat)),
                ("flow", Uniform::Number(scene.time * 0.011)),
                ("alpha", Uniform::Number(SILK_OPACITY)),
                ("px", Uniform::Number(GLINT_SIZE)),
                ("ca", Uniform::Color(mix(old.silk[0], new.silk[0], swapped))),
                ("cb", Uniform::Color(mix(old.silk[1], new.silk[1], swapped))),
                ("cy", Uniform::Color(mix(old.pale, new.pale, swapped))),
            ];
            let layers = [(&self.silk, true), (&self.glints, scene.level == VisualLevel::Full)];
            for ((program, mesh), _) in layers.into_iter().filter(|(_, is_shown)| *is_shown) {
                program.set(&surface);
                program.draw(mesh, usize::MAX);
            }
        }
        self.draw_veil(SHADOW, mix(old.deep, new.deep, swapped), 0.28, 0.56);
        self.draw_veil(HALO, mix(old.pale, new.pale, swapped), 0.5, -1.0);
        self.gl.blend(false);
    }

    fn draw_ground(&self, scene: &Scene<'_>, swapped: f32) {
        let colors = |palette: &Palette| [palette.base, palette.glow, palette.accent, palette.pale];
        let lights: Vec<_> =
            LIGHTS.iter().zip(LIGHT_OPACITY).map(|((_, size, edge), alpha)| [*size, *edge, alpha]).collect();
        let reveal = if scene.swap < 1.0 { lerp(200.0, 2500.0, swapped) } else { f32::MAX };
        self.ground.set(&[
            ("time", Uniform::Number(scene.time)),
            ("beat", Uniform::Number(scene.beat)),
            ("reveal", Uniform::Number(reveal.min(10_000.0))),
            ("center", Uniform::Pair(DISC_CENTER)),
            ("lights[0]", Uniform::Triples(&lights)),
            ("places[0]", Uniform::Pairs(&LIGHTS.map(|(place, ..)| place))),
            ("old[0]", Uniform::Triples(&colors(scene.old))),
            ("new[0]", Uniform::Triples(&colors(scene.new))),
        ]);
        self.ground.draw(&self.grid, usize::MAX);
    }

    /// 在 `area` 内画一块边缘柔和的椭圆。`core` 以内为实心，为负时从中心开始变淡。
    fn draw_veil(&self, area: Area, color: Rgb, opacity: f32, core: f32) {
        let [red, green, blue] = color;
        self.veil.set(&[
            ("area", Uniform::Four(area)),
            ("tint", Uniform::Four([red, green, blue, opacity])),
            ("core", Uniform::Number(core)),
        ]);
        self.veil.draw(&self.grid, usize::MAX);
    }
}

const CORNERS: [(usize, usize); 6] = [(0, 0), (1, 0), (0, 1), (1, 0), (1, 1), (0, 1)];

/// 把单位正方形分成小格，返回各顶点的坐标。
fn grid(columns: usize, rows: usize) -> Vec<f32> {
    let cells = (0..columns).flat_map(|x| (0..rows).map(move |y| (x, y)));
    let points = cells.flat_map(|(x, y)| CORNERS.map(|(right, down)| (x + right, y + down)));
    points.flat_map(|(x, y)| [x as f32 / columns as f32, y as f32 / rows as f32]).collect()
}

fn silk() -> Vec<f32> {
    let mut points = grid(SILK_COLUMNS, SILK_ROWS);
    points.iter_mut().skip(1).step_by(2).for_each(|v| *v = *v * 2.0 - 1.0);
    points
}

/// 按低差异序列分布，疏密均匀，再稍微打散以去掉格纹。
fn glints() -> Vec<f32> {
    let scatter = |index: f64, seed: f64| ((index * seed).sin() * 43_758.545_3).rem_euclid(1.0) - 0.5;
    let point = |index: usize| {
        let index = index as f64;
        let along = (index * 0.754_877_666 + scatter(index, 12.9898) * 0.024).rem_euclid(1.0);
        let across = ((index * 0.569_840_291).fract() + scatter(index, 78.233) * 0.07).clamp(0.0, 1.0) * 2.0 - 1.0;
        [along, across, (index * 0.236_067_9).fract() * 0.16, (index * 0.381_966).fract()].map(|part| part as f32)
    };
    (0..GLINTS).flat_map(point).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glints_cover_the_whole_ribbon_evenly() {
        let points = glints();
        let mut counts = [0; 10];
        for point in points.as_chunks::<4>().0 {
            assert!((0.0..1.0).contains(&point[0]) && (-1.0..=1.0).contains(&point[1]));
            counts[(point[0] * 10.0) as usize] += 1;
        }
        assert!(counts.iter().all(|count| (1400..1600).contains(count)), "{counts:?}");
    }

    #[test]
    fn the_grid_reaches_every_corner() {
        let points = grid(4, 2);
        assert_eq!(points.len(), 4 * 2 * 6 * 2);
        assert!(points.contains(&0.0) && points.contains(&1.0));
    }
}
