//! EasyTier 风格模块化 UDP 打洞子系统：
//! - `nat_matrix`：IPv4 NAT 角色矩阵与 Glare 单边仲裁；
//! - `port_spray`：全量无放回洗牌端口表与跨轮断点续扫；
//! - `socket_array`：持久化 84/25 套接字池（跨轮保活映射 + 假命中归还 + 空闲回收）；
//! - `coordinator`：统一编排 `ConeToSym`、`SymToCone` 与 `EasySymToEasySym`。

mod coordinator;
mod nat_matrix;
mod port_spray;
mod socket_array;

pub(super) use nat_matrix::is_glare_winner;
#[cfg(test)]
pub(super) use nat_matrix::{resolve_punch_method, PunchMethod};
#[cfg(test)]
pub(super) use port_spray::{build_easy_symmetric_ports, build_shuffled_port_pool};
pub(super) use port_spray::PortSprayState;
pub(super) use socket_array::PersistentUdpSocketPool;
