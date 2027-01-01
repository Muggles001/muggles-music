//! 与 Slint 共用显卡。

use slint::{BorrowedOpenGLTextureBuilder, BorrowedOpenGLTextureOrigin, GraphicsAPI, Image};
use visual::{Layer, Stage, VisualError, glow};

/// 在 `RenderingSetup` 时调用，直到 `RenderingTeardown` 时调用 [`Stage::detach`]。
/// 期间只在渲染通知中使用 `stage` 绘制。
pub(crate) fn attach(stage: &mut Stage, api: &GraphicsAPI<'_>, height: u32) -> Result<(), VisualError> {
    let GraphicsAPI::NativeOpenGL { get_proc_address } = api else {
        return Err(VisualError::Resource("界面没有使用 OpenGL".into()));
    };
    // SAFETY: Slint 在渲染通知期间保证上下文有效且为当前上下文，
    // 并在收回上下文之前发出 `RenderingTeardown`
    unsafe {
        let context = glow::Context::from_loader_function_cstr(|name| get_proc_address(name));
        stage.attach(context, height)
    }
}

/// 返回的图片须在 [`Stage::detach`] 之前从界面上移除。
pub(crate) fn image(layer: Layer) -> Image {
    // SAFETY: 纹理为 RGBA 格式，由 `Stage` 保留到 `detach`，界面在那之前已经换掉图片
    unsafe { BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(layer.texture, (layer.width, layer.height).into()) }
        .origin(BorrowedOpenGLTextureOrigin::BottomLeft)
        .build()
}
