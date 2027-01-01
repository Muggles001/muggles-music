//! OpenGL ES 的最小封装。显卡对象随所有者一起删除。
//!
//! 所有调用都要求创建时的上下文仍是当前上下文，由 [`crate::Stage`] 的调用者保证。

use std::{cell::RefCell, collections::HashMap, num::NonZeroU32, rc::Rc};

use glow::HasContext as _;

use crate::{VisualError, color::Rgb};

/// 着色器共用的开头。支持时使用高精度，否则圆的边缘会出现锯齿。
const FRAGMENT_HEADER: &str = "#version 100
#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif
";
const VERTEX_HEADER: &str = "#version 100
precision highp float;
";

pub(crate) struct Gl {
    context: glow::Context,
    /// 只有 ES 3 才有。与界面分开使用，互不影响顶点设置。
    vertex_array: Option<glow::VertexArray>,
}

impl Gl {
    pub fn new(context: glow::Context) -> Result<Rc<Self>, VisualError> {
        // SAFETY: 上下文有效，见模块说明
        let vertex_array = unsafe {
            let is_es3 = context.version().major >= 3;
            is_es3.then(|| context.create_vertex_array()).transpose().map_err(VisualError::Resource)?
        };
        Ok(Rc::new(Self { context, vertex_array }))
    }

    /// 显卡型号，用于排查问题。
    pub fn renderer(&self) -> String {
        // SAFETY: 上下文有效，见模块说明
        unsafe { self.context.get_parameter_string(glow::RENDERER) }
    }

    /// 只支持 OpenGL ES 2.0 的显卡都很旧，只适合最简单的画面。
    pub fn is_outdated(&self) -> bool {
        self.vertex_array.is_none()
    }

    /// 执行绘制，结束后恢复界面使用的状态；漏掉任何一项，界面都可能画错。
    pub fn isolated<T>(&self, draw: impl FnOnce() -> T) -> T {
        let gl = &self.context;
        // SAFETY: 上下文有效，见模块说明；恢复的都是刚读出的值
        unsafe {
            let saved = Saved::read(self);
            gl.bind_vertex_array_if(self.vertex_array);
            for feature in [glow::SCISSOR_TEST, glow::STENCIL_TEST, glow::DEPTH_TEST, glow::CULL_FACE, glow::BLEND] {
                gl.disable(feature);
            }
            gl.color_mask(true, true, true, true);
            gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            if self.vertex_array.is_some() {
                gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
                gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, None);
            }
            let result = draw();
            saved.restore(self);
            result
        }
    }

    /// 颜色须已乘以不透明度。
    pub fn blend(&self, is_on: bool) {
        // SAFETY: 上下文有效，见模块说明
        unsafe { if is_on { self.context.enable(glow::BLEND) } else { self.context.disable(glow::BLEND) } }
    }

    /// 驱动报告过的错误，没有时为空。
    pub fn take_error(&self) -> Option<u32> {
        // SAFETY: 上下文有效，见模块说明
        Some(unsafe { self.context.get_error() }).filter(|error| *error != glow::NO_ERROR)
    }
}

impl Drop for Gl {
    fn drop(&mut self) {
        if let Some(vertex_array) = self.vertex_array {
            // SAFETY: 由 `new` 创建，只在这里删除
            unsafe { self.context.delete_vertex_array(vertex_array) };
        }
    }
}

trait VertexArrayExt {
    unsafe fn bind_vertex_array_if(&self, array: Option<glow::VertexArray>);
}

impl VertexArrayExt for glow::Context {
    unsafe fn bind_vertex_array_if(&self, array: Option<glow::VertexArray>) {
        if array.is_some() {
            // SAFETY: 有顶点数组对象说明上下文支持它
            unsafe { self.bind_vertex_array(array) };
        }
    }
}

const TOGGLES: [u32; 6] =
    [glow::SCISSOR_TEST, glow::STENCIL_TEST, glow::DEPTH_TEST, glow::CULL_FACE, glow::BLEND, glow::DITHER];
const BLEND_FACTORS: [u32; 4] =
    [glow::BLEND_SRC_RGB, glow::BLEND_DST_RGB, glow::BLEND_SRC_ALPHA, glow::BLEND_DST_ALPHA];

struct Saved {
    unit: i32,
    texture: Option<glow::Texture>,
    framebuffer: Option<glow::Framebuffer>,
    buffer: Option<glow::Buffer>,
    vertex_array: Option<glow::VertexArray>,
    program: Option<glow::Program>,
    viewport: [i32; 4],
    toggles: [bool; 6],
    blend: [i32; 4],
    clear: [f32; 4],
    mask: [i32; 4],
    alignment: i32,
    row_length: i32,
    unpack_buffer: Option<glow::Buffer>,
}

impl Saved {
    /// # Safety
    /// 上下文须是当前上下文。
    unsafe fn read(gl: &Gl) -> Self {
        let is_es3 = gl.vertex_array.is_some();
        let gl = &gl.context;
        // SAFETY: 由调用者保证
        unsafe {
            let unit = gl.get_parameter_i32(glow::ACTIVE_TEXTURE);
            gl.active_texture(glow::TEXTURE0);
            let (mut viewport, mut clear, mut mask) = ([0; 4], [0.0; 4], [0; 4]);
            gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
            gl.get_parameter_f32_slice(glow::COLOR_CLEAR_VALUE, &mut clear);
            gl.get_parameter_i32_slice(glow::COLOR_WRITEMASK, &mut mask);
            Self {
                unit,
                texture: gl.get_parameter_texture(glow::TEXTURE_BINDING_2D),
                framebuffer: gl.get_parameter_framebuffer(glow::FRAMEBUFFER_BINDING),
                buffer: gl.get_parameter_buffer(glow::ARRAY_BUFFER_BINDING),
                vertex_array: is_es3.then(|| gl.get_parameter_vertex_array(glow::VERTEX_ARRAY_BINDING)).flatten(),
                program: gl.get_parameter_program(glow::CURRENT_PROGRAM),
                viewport,
                toggles: TOGGLES.map(|feature| gl.is_enabled(feature)),
                blend: BLEND_FACTORS.map(|factor| gl.get_parameter_i32(factor)),
                clear,
                mask,
                alignment: gl.get_parameter_i32(glow::UNPACK_ALIGNMENT),
                row_length: if is_es3 { gl.get_parameter_i32(glow::UNPACK_ROW_LENGTH) } else { 0 },
                unpack_buffer: is_es3.then(|| gl.get_parameter_buffer(glow::PIXEL_UNPACK_BUFFER_BINDING)).flatten(),
            }
        }
    }

    /// # Safety
    /// 上下文须与读取时相同。
    unsafe fn restore(self, gl: &Gl) {
        let is_es3 = gl.vertex_array.is_some();
        let gl = &gl.context;
        // SAFETY: 由调用者保证
        unsafe {
            for (feature, is_on) in TOGGLES.into_iter().zip(self.toggles) {
                if is_on { gl.enable(feature) } else { gl.disable(feature) }
            }
            let [source, target, source_alpha, target_alpha] = self.blend.map(|factor| factor as u32);
            gl.blend_func_separate(source, target, source_alpha, target_alpha);
            let [red, green, blue, alpha] = self.clear;
            gl.clear_color(red, green, blue, alpha);
            let [red, green, blue, alpha] = self.mask.map(|part| part != 0);
            gl.color_mask(red, green, blue, alpha);
            let [x, y, width, height] = self.viewport;
            gl.viewport(x, y, width, height);
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, self.alignment);
            if is_es3 {
                gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, self.row_length);
                gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, self.unpack_buffer);
                gl.bind_vertex_array(self.vertex_array);
            }
            gl.bind_buffer(glow::ARRAY_BUFFER, self.buffer);
            gl.bind_framebuffer(glow::FRAMEBUFFER, self.framebuffer);
            gl.use_program(self.program);
            gl.bind_texture(glow::TEXTURE_2D, self.texture);
            gl.active_texture(self.unit as u32);
        }
    }
}

/// 着色器参数。颜色也是三个分量。
#[derive(Clone, Copy)]
pub(crate) enum Uniform<'a> {
    Number(f32),
    Pair([f32; 2]),
    Color(Rgb),
    Four([f32; 4]),
    Pairs(&'a [[f32; 2]]),
    Triples(&'a [[f32; 3]]),
    /// 使用第几个纹理单元。
    Unit(i32),
}

pub(crate) struct Program {
    gl: Rc<Gl>,
    program: glow::Program,
    /// 每个顶点属性的位置和分量数，按在顶点数据中的顺序排列。
    attributes: Vec<(u32, i32)>,
    stride: i32,
    locations: RefCell<HashMap<&'static str, Option<glow::UniformLocation>>>,
}

impl Program {
    /// `attributes` 是顶点属性的名称和分量数，须与顶点数据的顺序一致。
    pub fn new(gl: &Rc<Gl>, vertex: &str, fragment: &str, attributes: &[(&str, i32)]) -> Result<Self, VisualError> {
        // SAFETY: 上下文有效，见模块说明
        unsafe {
            let context = &gl.context;
            let program = context.create_program().map_err(VisualError::Resource)?;
            let mut this =
                Self { gl: gl.clone(), program, attributes: Vec::new(), stride: 0, locations: RefCell::default() };
            let parts = [
                (glow::VERTEX_SHADER, format!("{VERTEX_HEADER}{vertex}")),
                (glow::FRAGMENT_SHADER, format!("{FRAGMENT_HEADER}{fragment}")),
            ];
            for (kind, source) in parts {
                let shader = context.create_shader(kind).map_err(VisualError::Resource)?;
                context.shader_source(shader, &source);
                context.compile_shader(shader);
                let is_compiled = context.get_shader_compile_status(shader);
                let log = if is_compiled { String::new() } else { context.get_shader_info_log(shader) };
                context.attach_shader(program, shader);
                // 附着期间仍然有效，随程序一起删除
                context.delete_shader(shader);
                if !is_compiled {
                    return Err(VisualError::Shader(log));
                }
            }
            context.link_program(program);
            if !context.get_program_link_status(program) {
                return Err(VisualError::Shader(context.get_program_info_log(program)));
            }
            for (name, size) in attributes {
                let location = context.get_attrib_location(program, name);
                this.attributes.push((location.ok_or_else(|| VisualError::Shader((*name).to_owned()))?, *size));
                this.stride += size;
            }
            Ok(this)
        }
    }

    pub fn set(&self, uniforms: &[(&'static str, Uniform<'_>)]) {
        let gl = &self.gl.context;
        let mut locations = self.locations.borrow_mut();
        // SAFETY: 上下文有效，见模块说明；参数属于刚启用的程序
        unsafe {
            gl.use_program(Some(self.program));
            for (name, value) in uniforms {
                let location = locations.entry(name).or_insert_with(|| gl.get_uniform_location(self.program, name));
                let location = location.as_ref();
                match value {
                    Uniform::Number(value) => gl.uniform_1_f32(location, *value),
                    Uniform::Pair([x, y]) => gl.uniform_2_f32(location, *x, *y),
                    Uniform::Color([red, green, blue]) => gl.uniform_3_f32(location, *red, *green, *blue),
                    Uniform::Four([x, y, z, w]) => gl.uniform_4_f32(location, *x, *y, *z, *w),
                    Uniform::Pairs(values) => gl.uniform_2_f32_slice(location, values.as_flattened()),
                    Uniform::Triples(values) => gl.uniform_3_f32_slice(location, values.as_flattened()),
                    Uniform::Unit(unit) => gl.uniform_1_i32(location, *unit),
                }
            }
        }
    }

    /// 画出 `mesh` 的前 `limit` 个顶点。
    pub fn draw(&self, mesh: &Mesh, limit: usize) {
        let gl = &self.gl.context;
        let count = mesh.len / self.stride as usize;
        // SAFETY: 上下文有效，见模块说明；顶点数量不超过缓冲区中的数量
        unsafe {
            gl.use_program(Some(self.program));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(mesh.buffer));
            let mut offset = 0;
            for (location, size) in &self.attributes {
                gl.enable_vertex_attrib_array(*location);
                gl.vertex_attrib_pointer_f32(*location, *size, glow::FLOAT, false, self.stride * 4, offset * 4);
                offset += size;
            }
            gl.draw_arrays(mesh.mode, 0, count.min(limit) as i32);
            for (location, _) in &self.attributes {
                gl.disable_vertex_attrib_array(*location);
            }
        }
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        // SAFETY: 由 `new` 创建，只在这里删除
        unsafe { self.gl.context.delete_program(self.program) };
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Shape {
    Triangles,
    Points,
}

pub(crate) struct Mesh {
    gl: Rc<Gl>,
    buffer: glow::Buffer,
    mode: u32,
    /// 数据的个数，不是顶点数。
    len: usize,
}

impl Mesh {
    pub fn new(gl: &Rc<Gl>, shape: Shape, data: &[f32]) -> Result<Self, VisualError> {
        let mode = match shape {
            Shape::Triangles => glow::TRIANGLES,
            Shape::Points => glow::POINTS,
        };
        // SAFETY: 上下文有效，见模块说明
        let buffer = unsafe { gl.context.create_buffer() }.map_err(VisualError::Resource)?;
        let mut mesh = Self { gl: gl.clone(), buffer, mode, len: 0 };
        mesh.upload(data, glow::STATIC_DRAW);
        Ok(mesh)
    }

    /// 铺满整个目标的矩形，顶点属性为两个 -1 到 1 的坐标。
    pub fn full(gl: &Rc<Gl>) -> Result<Self, VisualError> {
        Self::new(gl, Shape::Triangles, &[-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, 1.0, 1.0, -1.0, 1.0])
    }

    /// 换成新的内容，用于每帧都变化的形状。
    pub fn replace(&mut self, data: &[f32]) {
        self.upload(data, glow::STREAM_DRAW);
    }

    fn upload(&mut self, data: &[f32], usage: u32) {
        let gl = &self.gl.context;
        let bytes: Vec<u8> = data.iter().flat_map(|value| value.to_ne_bytes()).collect();
        // SAFETY: 上下文有效，见模块说明
        unsafe {
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.buffer));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, usage);
        }
        self.len = data.len();
    }
}

impl Drop for Mesh {
    fn drop(&mut self) {
        // SAFETY: 由 `new` 创建，只在这里删除
        unsafe { self.gl.context.delete_buffer(self.buffer) };
    }
}

pub(crate) struct Texture {
    gl: Rc<Gl>,
    texture: glow::Texture,
    pub width: u32,
    pub height: u32,
}

impl Texture {
    /// `pixels` 为空时内容不确定，须先画满再使用。
    pub fn new(gl: &Rc<Gl>, width: u32, height: u32, pixels: Option<&[u8]>) -> Result<Self, VisualError> {
        if pixels.is_some_and(|pixels| pixels.len() != width as usize * height as usize * 4) {
            return Err(VisualError::Resource("图片尺寸不符".into()));
        }
        // SAFETY: 上下文有效，见模块说明；像素数量已经核对
        unsafe {
            let context = &gl.context;
            let texture = context.create_texture().map_err(VisualError::Resource)?;
            let this = Self { gl: gl.clone(), texture, width, height };
            context.bind_texture(glow::TEXTURE_2D, Some(texture));
            for (name, value) in [
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                // ES 2 只有这种方式支持任意尺寸的图片
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            ] {
                context.tex_parameter_i32(glow::TEXTURE_2D, name, value as i32);
            }
            context.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA as i32,
                width as i32,
                height as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(pixels),
            );
            Ok(this)
        }
    }

    pub fn bind(&self, unit: u32) {
        let gl = &self.gl.context;
        // SAFETY: 上下文有效，见模块说明
        unsafe {
            gl.active_texture(glow::TEXTURE0 + unit);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
            gl.active_texture(glow::TEXTURE0);
        }
    }

    pub fn id(&self) -> NonZeroU32 {
        self.texture.0
    }
}

impl Drop for Texture {
    fn drop(&mut self) {
        // SAFETY: 由 `new` 创建，只在这里删除
        unsafe { self.gl.context.delete_texture(self.texture) };
    }
}

/// 可以画上去的纹理，第一行在底部。
pub(crate) struct Target {
    framebuffer: glow::Framebuffer,
    pub texture: Texture,
}

impl Target {
    pub fn new(gl: &Rc<Gl>, width: u32, height: u32) -> Result<Self, VisualError> {
        let texture = Texture::new(gl, width, height, None)?;
        // SAFETY: 上下文有效，见模块说明
        unsafe {
            let context = &gl.context;
            let framebuffer = context.create_framebuffer().map_err(VisualError::Resource)?;
            let this = Self { framebuffer, texture };
            context.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            context.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(this.texture.texture),
                0,
            );
            match context.check_framebuffer_status(glow::FRAMEBUFFER) {
                glow::FRAMEBUFFER_COMPLETE => Ok(this),
                status => Err(VisualError::Resource(format!("画布 {width}x{height} 状态 {status:#x}"))),
            }
        }
    }

    /// 之后的绘制都画到这里。先清空，移动显卡不必读回旧内容。
    pub fn begin(&self) {
        let gl = &self.texture.gl.context;
        // SAFETY: 上下文有效，见模块说明
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.framebuffer));
            gl.viewport(0, 0, self.texture.width as i32, self.texture.height as i32);
            gl.clear_color(0.0, 0.0, 0.0, 0.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
        }
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        // SAFETY: 由 `new` 创建，只在这里删除
        unsafe { self.texture.gl.context.delete_framebuffer(self.framebuffer) };
    }
}

/// 轮流使用的两张画布。界面只在纹理换成另一张时才重画。
pub(crate) struct Canvas {
    targets: [Target; 2],
    current: usize,
}

impl Canvas {
    pub fn new(gl: &Rc<Gl>, width: u32, height: u32) -> Result<Self, VisualError> {
        Ok(Self { targets: [Target::new(gl, width, height)?, Target::new(gl, width, height)?], current: 0 })
    }

    /// 换到另一张画布并清空。
    pub fn begin(&mut self) {
        self.current = 1 - self.current;
        self.texture_target().begin();
    }

    pub fn texture(&self) -> &Texture {
        &self.texture_target().texture
    }

    fn texture_target(&self) -> &Target {
        &self.targets[self.current]
    }
}
