use thiserror::Error;

/// 宿主操作错误。
#[derive(Debug, Clone, Error)]
pub enum HostError {
    /// 扫描失败（目录不可读等）。
    #[error("插件扫描失败：{0}")]
    Scan(String),
    /// 加载插件失败（找不到、dlopen 失败等）。
    #[error("插件加载失败：{0}")]
    Load(String),
    /// 插件没有编辑器。
    #[error("该插件没有原生界面")]
    NoEditor,
    /// 当前平台无法承载插件原生界面（如 Linux 上 baseview 后端不可用）。
    #[error("当前平台不支持插件原生界面")]
    EditorUnsupported,
    /// 插件的界面只支持「嵌入宿主窗口」，而宿主没给它窗口。
    #[error("该插件的界面需要宿主提供一个原生窗口")]
    EditorNeedsHostWindow,
    /// 编辑器操作失败。
    #[error("插件界面错误：{0}")]
    Editor(String),
    /// 插件在限定时间内没有完成操作。
    ///
    /// 典型情形是插件在自己的构造函数或 `IPlugView::attached` 里弹出了一个**不可见**的模态框、
    /// 或者在等一条已经消失的「消息线程」。宿主不能跟着一起等死：超时后这条插件线程被判定为
    /// 卡住，后续操作直接失败，别的插件照常工作。
    #[error("插件没有响应（{0}）")]
    Timeout(String),
    /// The plug-in answered that it cannot start, usually because files its installer puts
    /// elsewhere, or its licence, are missing.
    #[error("插件拒绝启动，可能缺少它自己的文件或授权，请用官方安装程序重新安装（{0}）")]
    Refused(String),
    /// The plug-in crashed, in a trial run or on its own thread. The application goes on
    /// without it.
    #[error("插件崩溃（{0}）")]
    Crashed(String),
}

impl HostError {
    /// A stable name for the kind of error, for the interface to choose its own words by.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Refused(_) => "refused",
            Self::Crashed(_) => "crashed",
            Self::Timeout(_) => "timeout",
            _ => "failed",
        }
    }

    /// Whether the plug-in should be left alone until the user asks for it again.
    pub fn is_dangerous(&self) -> bool {
        matches!(self, Self::Timeout(_) | Self::Crashed(_))
    }
}
