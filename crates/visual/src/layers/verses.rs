//! 歌词：把 [`Sheet`] 给出的形状画到画布上，并管理每句歌词的图片。

use std::{collections::HashMap, rc::Rc};

use crate::{
    VisualError, VisualLevel,
    color::{Rgb, mix},
    gl::{Canvas, Gl, Mesh, Program, Shape, Target, Texture, Uniform},
    layers::Area,
    motion::approach,
    palette::Palette,
    score::Score,
    sheet::{Piece, Sheet},
    typeset::{Bitmap, Done, Typesetter, VersePaint},
};

pub(crate) const AREA: Area = [1016.0, 200.0, 904.0, 800.0];
/// 当前句左上角在画布中的位置。
const ORIGIN: [f32; 2] = [32.0, 268.0];
/// 一帧上传更多图片会让画面停顿。
const UPLOADS_PER_FRAME: usize = 1;
/// 前两个模糊通道对应的模糊程度，见 [`crate::typeset`]。
const BLUR_STEPS: [f32; 2] = [1.8, 3.6];
const DOT_PIXELS: u32 = 48;

const VERTEX: &str = "
attribute vec4 a;
attribute vec2 b;
varying vec2 uv, paint;
uniform vec2 canvas, origin, picture;
void main() {
  uv = a.zw / picture;
  paint = b;
  vec2 p = (a.xy + origin) / canvas;
  gl_Position = vec4(p.x * 2. - 1., 1. - p.y * 2., 0., 1.);
}";

/// `paint` 依次为填充位置和不透明度。画布上下边缘逐渐透明。
const FRAGMENT: &str = "
varying vec2 uv, paint;
uniform sampler2D image;
uniform vec4 sharpness;
uniform vec3 sung, plain;
uniform float height;
void main() {
  float y = 1. - gl_FragCoord.y / height;
  float shown = clamp(min(y / .17, (1. - y) / .28), 0., 1.) * dot(texture2D(image, uv), sharpness) * paint.y;
  float m = shown * mix(1., .38, clamp((paint.x - .45) / .45, 0., 1.));
  gl_FragColor = vec4(mix(sung, plain, clamp(paint.x / .45, 0., 1.)) * m, m);
}";

const OUTPUT_VERTEX: &str = "
attribute vec2 a;
varying vec2 uv;
void main() { uv = a * .5 + .5; gl_Position = vec4(a, 0., 1.); }";

/// 混合时颜色须乘以不透明度，界面却需要没有乘过的。
const OUTPUT_FRAGMENT: &str = "
varying vec2 uv;
uniform sampler2D image;
void main() { vec4 c = texture2D(image, uv); gl_FragColor = vec4(c.rgb / max(c.a, .004), c.a); }";

struct Paint {
    main: Texture,
    translation: Option<Texture>,
}

enum Slot {
    /// 已交给排版线程。
    Requested,
    Waiting(VersePaint),
    Ready(Paint),
}

struct Leaf {
    sheet: Sheet,
    slots: HashMap<usize, Slot>,
}

/// 显卡资源，随窗口创建和销毁。
struct Canvases {
    gl: Rc<Gl>,
    /// 各句先混合到这里。
    blended: Target,
    canvas: Canvas,
    output: (Program, Mesh),
    program: Program,
    mesh: Mesh,
    dot: Texture,
    scale: f32,
}

pub(crate) struct Verses {
    typesetter: Option<Typesetter>,
    /// 正在显示的歌词。
    leaf: Option<Leaf>,
    /// 上一首的歌词，正在淡出。
    leaving: Option<Leaf>,
    canvases: Option<Canvases>,
}

impl Verses {
    pub fn new() -> Self {
        Self { typesetter: Typesetter::start(), leaf: None, leaving: None, canvases: None }
    }

    pub fn attach(&mut self, gl: &Rc<Gl>, scale: f32) -> Result<(), VisualError> {
        let size = [AREA[2], AREA[3]].map(|side| (side * scale).round() as u32);
        self.canvases = Some(Canvases {
            gl: gl.clone(),
            blended: Target::new(gl, size[0], size[1])?,
            canvas: Canvas::new(gl, size[0], size[1])?,
            output: (Program::new(gl, OUTPUT_VERTEX, OUTPUT_FRAGMENT, &[("a", 2)])?, Mesh::full(gl)?),
            program: Program::new(gl, VERTEX, FRAGMENT, &[("a", 4), ("b", 2)])?,
            mesh: Mesh::new(gl, Shape::Triangles, &[])?,
            dot: Texture::new(gl, DOT_PIXELS, DOT_PIXELS, Some(&dot()))?,
            scale,
        });
        Ok(())
    }

    pub fn detach(&mut self) {
        for leaf in [&mut self.leaf, &mut self.leaving].into_iter().flatten() {
            leaf.slots.clear();
        }
        self.canvases = None;
    }

    /// 换成另一首歌的歌词，原来的淡出。
    pub fn replace(&mut self, score: Option<Score>) {
        if let Some(leaf) = self.leaf.take() {
            self.leaving = Some(leaf);
        }
        if let (Some(score), Some(typesetter)) = (score, &self.typesetter) {
            typesetter.measure(score.verses.clone());
            self.leaf = Some(Leaf { sheet: Sheet::new(score), slots: HashMap::new() });
        }
    }

    pub fn step(&mut self, position_ms: u64, played: f32, seconds: f32) {
        if let Some(leaf) = &mut self.leaf {
            leaf.sheet.step(position_ms, played, seconds);
            approach(&mut leaf.sheet.opacity, 1.0, 6.0, seconds);
        }
        if let Some(leaf) = &mut self.leaving {
            approach(&mut leaf.sheet.opacity, 0.0, 8.0, seconds);
            if leaf.sheet.opacity < 0.02 {
                self.leaving = None;
            }
        }
    }

    /// 接收排版结果，并请求即将显示的句子。
    fn load(&mut self) -> Result<(), VisualError> {
        let (Some(typesetter), Some(leaf), Some(canvases)) = (&self.typesetter, &mut self.leaf, &self.canvases) else {
            return Ok(());
        };
        while let Some(done) = typesetter.poll() {
            match done {
                Done::Measured(shapes) => leaf.sheet.set_shapes(shapes),
                // 资源重建前请求的图片也能用
                Done::Painted(index, paint) => drop(leaf.slots.insert(index, Slot::Waiting(paint))),
            }
        }
        let visible = leaf.sheet.visible();
        leaf.slots.retain(|index, _| visible.contains(index));
        let mut uploads = 0;
        for index in visible {
            match leaf.slots.get(&index) {
                None => {
                    typesetter.paint(leaf.sheet.score.verses.clone(), index, canvases.scale);
                    leaf.slots.insert(index, Slot::Requested);
                }
                Some(Slot::Waiting(paint)) if uploads < UPLOADS_PER_FRAME => {
                    uploads += 1;
                    let upload =
                        |bitmap: &Bitmap| Texture::new(&canvases.gl, bitmap.width, bitmap.height, Some(&bitmap.pixels));
                    let translation = paint.translation.as_ref().map(upload).transpose()?;
                    let paint = Paint { main: upload(&paint.main)?, translation };
                    leaf.slots.insert(index, Slot::Ready(paint));
                }
                Some(_) => {}
            }
        }
        Ok(())
    }

    /// `palettes` 依次为旧配色、新配色和变化程度。
    pub fn draw(
        &mut self,
        position_ms: u64,
        level: VisualLevel,
        palettes: (&Palette, &Palette, f32),
    ) -> Result<(), VisualError> {
        self.load()?;
        let Some(canvases) = &mut self.canvases else { return Ok(()) };
        let tint = |pick: fn(&Palette) -> Rgb| mix(pick(palettes.0), pick(palettes.1), palettes.2);
        let (ink, deep, subtle) = (tint(|p| p.ink), tint(|p| p.deep), tint(|p| p.subtle));
        canvases.blended.begin();
        canvases.gl.blend(true);
        canvases.program.set(&[
            ("canvas", Uniform::Pair([AREA[2], AREA[3]])),
            ("origin", Uniform::Pair(ORIGIN)),
            ("height", Uniform::Number(canvases.canvas.texture().height as f32)),
            ("image", Uniform::Unit(0)),
        ]);
        for leaf in [&self.leaving, &self.leaf].into_iter().flatten() {
            for (index, slot) in &leaf.slots {
                let Slot::Ready(paint) = slot else { continue };
                let drawing = leaf.sheet.draw(*index, position_ms);
                let blur = if level == VisualLevel::Full { drawing.blur } else { 0.0 };
                canvases.draw(&drawing.glow, &paint.main, [0.0, 0.0, 0.0, 1.6], [[1.0; 3]; 2]);
                canvases.draw(&drawing.text, &paint.main, sharpness(blur), [ink, deep]);
                if let Some(translation) = &paint.translation {
                    canvases.draw(&drawing.translation, translation, [1.0, 0.0, 0.0, 0.0], [subtle; 2]);
                }
            }
            canvases.draw_dots(&leaf.sheet.dots(), ink);
        }
        canvases.gl.blend(false);
        canvases.canvas.begin();
        canvases.blended.texture.bind(0);
        let (program, mesh) = &canvases.output;
        program.set(&[("image", Uniform::Unit(0))]);
        program.draw(mesh, usize::MAX);
        Ok(())
    }

    pub fn texture(&self) -> Option<&Texture> {
        Some(self.canvases.as_ref()?.canvas.texture())
    }

    /// 有歌词可显示。
    pub fn is_showing(&self) -> bool {
        self.leaf.is_some()
    }
}

impl Canvases {
    fn draw(&mut self, pieces: &[Piece], image: &Texture, sharpness: [f32; 4], [sung, plain]: [Rgb; 2]) {
        let size = [image.width as f32, image.height as f32].map(|side| side / self.scale);
        self.mesh.replace(&pieces.iter().flat_map(corners).collect::<Vec<_>>());
        image.bind(0);
        self.program.set(&[
            ("picture", Uniform::Pair(size)),
            ("sharpness", Uniform::Four(sharpness)),
            ("sung", Uniform::Color(sung)),
            ("plain", Uniform::Color(plain)),
        ]);
        self.program.draw(&self.mesh, usize::MAX);
    }

    fn draw_dots(&mut self, pieces: &[Piece], color: Rgb) {
        self.mesh.replace(&pieces.iter().flat_map(corners).collect::<Vec<_>>());
        self.dot.bind(0);
        self.program.set(&[
            ("picture", Uniform::Pair([1.0; 2])),
            ("sharpness", Uniform::Four([1.0, 0.0, 0.0, 0.0])),
            ("sung", Uniform::Color(color)),
            ("plain", Uniform::Color(color)),
        ]);
        self.program.draw(&self.mesh, usize::MAX);
    }
}

/// 在清晰和两档模糊之间过渡。
fn sharpness(blur: f32) -> [f32; 4] {
    let [near, far] = BLUR_STEPS;
    if blur <= near {
        let amount = (blur / near).max(0.0);
        [1.0 - amount, amount, 0.0, 0.0]
    } else {
        let amount = ((blur - near) / (far - near)).min(1.0);
        [0.0, 1.0 - amount, amount, 0.0]
    }
}

/// 两个三角形的顶点：位置、图片中的位置、填充位置和不透明度。
fn corners(piece: &Piece) -> [f32; 36] {
    let corner = |right: usize, down: usize| {
        let (x, y) = (right * 2, down * 2 + 1);
        [piece.place[x], piece.place[y], piece.source[x], piece.source[y], piece.fill[right], piece.opacity[right]]
    };
    let corners = [(0, 0), (1, 0), (0, 1), (1, 0), (1, 1), (0, 1)].map(|(right, down)| corner(right, down));
    std::array::from_fn(|index| corners[index / 6][index % 6])
}

fn dot() -> Vec<u8> {
    let center = DOT_PIXELS as f32 / 2.0;
    let covered = |index: u32| {
        let (x, y) = ((index % DOT_PIXELS) as f32 + 0.5 - center, (index / DOT_PIXELS) as f32 + 0.5 - center);
        ((center - 0.5 - x.hypot(y)).clamp(0.0, 1.0) * 255.0) as u8
    };
    (0..DOT_PIXELS * DOT_PIXELS).flat_map(|index| [covered(index); 4]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_steps_always_add_up_to_one_picture() {
        for blur in [0.0, 0.9, 1.8, 2.4, 3.6, 9.0] {
            assert!((sharpness(blur).iter().sum::<f32>() - 1.0).abs() < 0.001);
        }
        assert_eq!((sharpness(0.0)[0], sharpness(3.6)[2]), (1.0, 1.0));
    }
}
