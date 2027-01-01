//! HTTP 客户端。超时、重试、断点续传和证书验证只在这里处理，调用方不再叠加重试。
//!
//! 所有操作都是异步的，需要在 Tokio 运行时中执行；丢弃返回的 future 即取消请求。
#![forbid(unsafe_code)]

mod client;
mod download;
mod error;
mod request;
mod tls;

pub use client::{Http, NetConfig, ProxyLookup};
pub use download::{Download, ResumePoint};
pub use error::NetError;
pub use request::{Body, Request, Response};
