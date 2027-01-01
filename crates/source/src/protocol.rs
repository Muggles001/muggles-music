//! 主进程与脚本进程之间的消息，每条占一行 JSON。两边都忽略不认识的字段。
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Serialize, Deserialize)]
pub(crate) struct Request {
    pub id: u64,
    #[serde(flatten)]
    pub call: Call,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum Call {
    /// 启动脚本。`info` 是脚本头部信息，回复内容是脚本声明的平台。
    Load {
        info: Map<String, Value>,
        script: String,
    },
    Resolve {
        source: String,
        action: String,
        info: Value,
    },
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Reply {
    pub id: u64,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Outcome {
    Data(Value),
    Error(String),
}
