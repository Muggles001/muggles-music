/// 画面无法绘制。播放不受影响，界面应改用静态画面。
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum VisualError {
    /// 附带显卡驱动给出的说明。
    #[error("着色器无法使用: {0}")]
    Shader(String),
    #[error("显卡资源不足: {0}")]
    Resource(String),
}
