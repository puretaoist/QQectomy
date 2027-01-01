//! EasyTier 风格 NAT 角色矩阵与单边发起仲裁：
//! - 严格按 IPv4 NAT 分类决定打洞方法与唯一主发起方，避免双边同时发 Offer 互顶掉刚打通的洞；
//! - `Sym -> Unknown` 同样允许启动 84-socket 探测，不因对端 STUN 尚未分类完成而干等。

use super::super::protocol::NatType;

/// 打洞策略枚举（对标 EasyTier `UdpPunchClientMethod`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::p2p) enum PunchMethod {
    /// 无需特殊对称打洞，走常规主套接字双向探测 + Source Observation。
    ConeToCone,
    /// 本端为对称 NAT、对端为 Cone/Open/Unknown：本端使用持久化 84-socket 池发包探测。
    SymToCone,
    /// 本端为 Cone/Open、对端为对称 NAT：本端主套接字按断点续扫喷包。
    ConeToSym,
    /// 双方均为可预测步长对称 NAT：双方各开 25 只 socket 互打偏移端口窗口。
    EasySymToEasySym,
    /// 双方均为不可预测的严格对称 NAT（HardSym <-> HardSym），UDP 打洞不可行。
    Incompatible,
}

/// 根据双端 **真实 IPv4 NAT 类型** 决定打洞策略。
pub(in crate::p2p) fn resolve_punch_method(local_v4: NatType, peer_v4: NatType) -> PunchMethod {
    if matches!(local_v4, NatType::EasySymmetric { .. })
        && matches!(peer_v4, NatType::EasySymmetric { .. })
    {
        return PunchMethod::EasySymToEasySym;
    }
    if local_v4.is_symmetric() && peer_v4.is_symmetric() {
        return PunchMethod::Incompatible;
    }
    if local_v4.is_symmetric()
        && matches!(peer_v4, NatType::Cone | NatType::Open | NatType::Unknown)
    {
        return PunchMethod::SymToCone;
    }
    if matches!(local_v4, NatType::Cone | NatType::Open) && peer_v4.is_symmetric() {
        return PunchMethod::ConeToSym;
    }
    PunchMethod::ConeToCone
}

/// 当双端同时发出 Offer（Glare 碰撞）时，裁决我方是否胜出并保留己方 Initiator 会话：
/// - 若一方是对称 NAT、另一方是 Cone/Open，优先让对称 NAT 方当主发起方（便于持久化 84-socket 池控节奏）；
/// - 同级 NAT 类型时按公钥字典序唯一裁决，确保双边严格收敛到同一条 `session_id`。
pub(in crate::p2p) fn is_glare_winner(
    my_pk: &str,
    peer_pk: &str,
    my_v4: NatType,
    peer_v4: Option<NatType>,
) -> bool {
    let peer_nat = peer_v4.unwrap_or(NatType::Unknown);
    let my_sym = my_v4.is_symmetric();
    let peer_sym = peer_nat.is_symmetric();
    if my_sym != peer_sym {
        return my_sym;
    }
    my_pk > peer_pk
}
