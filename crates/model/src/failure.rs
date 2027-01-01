/// 错误的处理方式。每个模块的错误都要归入其中一类，界面据此决定给用户什么操作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    /// 稍后重试可能成功。
    Retryable,
    /// 需要用户处理，例如清理空间、校准时间或重新登录。
    NeedsUser,
    /// 重试没有意义。
    Permanent,
}
