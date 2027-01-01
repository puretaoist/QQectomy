# QQectomy — 零服务器轻量端到端加密 IM（Flutter + Rust）

<p align="center">
  <img src="assets/branding/qqectomy_icon_256.png" alt="QQectomy 图标" width="120" />
</p>

QQectomy 是一款 **无需自建中心服务器** 的跨平台即时通讯客户端（Android / Windows），采用 **Flutter UI + Rust 核心库** 架构，将 **P2P UDP 直连**、**Nostr 去中心化加密中继** 与 **标准邮箱（IMAP/SMTP）** 融合成一套自适应端到端加密消息通道，并内置 **Telegram 式独立 AI Bot 账号** 与主题工坊。

---

## 核心特性

### 1. 三层自适应端到端加密传输

| 内容类型 | 默认路由策略 | 说明 |
| --- | --- | --- |
| 普通文字 / 控制消息 | 活跃 P2P 直连 → Nostr → 邮箱 | 不等待冷打洞超时，确保首条文字秒级送达 |
| 聊天图片 / 贴纸 / 小附件（≤ 128 KiB） | P2P 直连 → Nostr 加密分片 → 邮箱 | 支持 24h 分片持久化、缺片选择性补收与 SHA-256 乐观哈希引用 |
| 大图片 / 视频 / 大文件（> 128 KiB，≤ 48 MiB） | P2P 直连 → 邮箱兜底 | Nostr 仅传加密清单并即时唤醒对端 IMAP 同步，绝不向中继灌大流量 |
| 加密小群 | 活跃 P2P + Nostr（支持混合邮箱成员） | 成员上限 10 人（含群主），群状态由群主 BIP-340 签名防篡改 |

- **P2P 直连与弱网穿透**：默认开启，集成双栈 IPv6 / 局域网 / 多路 STUN 探测、NAT 类型识别、对称穿透、分块确认与重传流控、失败阶梯冷却（30 / 60 / 120s）；配置代理时可在设置中开启「代理严格隐私模式」禁用 UDP 直连以隐藏真实 IP。
- **Nostr 主力引擎**：基于 `rust-nostr` (`nostr-sdk`) 实现 NIP-01、NIP-17/NIP-59 Gift Wrap 端到端加密、NIP-42 自动鉴权、`kind: 10050` 收件箱中继发现与 NIP-77 Negentropy 离线增量同步。
- **标准邮箱兜底**：内置 QQ 邮箱一键预设（也兼容 163 / Gmail / Outlook 等标准 IMAP/SMTP），适用于大文件、Nostr 全断线或纯邮箱联系人；双方绑定公钥后正文与附件同样端到端加密。

### 2. Telegram 式独立 AI Bot 账号

- **独立身份**：每个账号可创建最多 8 个独立 Bot，系统为每个 Bot 生成独立 Nostr 密钥对（`npub/nsec`），私钥与模型配置加密保存在创建者设备 `bots.vault` 中，绝不进入聊天历史或普通备份。
- **可加好友、可入小群**：Bot 自带专属蓝色 `BOT` 徽标与二维码名片，好友扫码添加后可私聊；拉入加密小群后遵循 **Privacy Mode**（仅响应 `@BotName 问题` 或 `/ask@BotName 问题`）。
- **4 层协议级防循环**：NIP-17 Rumor 携带 `["echo-bot", "1"]` 标记 + 自发屏蔽 + 本机 Bot 互拒 + 远端已知 `is_bot` 联系人屏蔽，杜绝 Bot 间无限循环触发。
- **精细化管控与多模型支持**：支持 `仅自己 / 指定会话白名单 / 双向好友与同群 / 所有人` 四级权限、每日额度与单人每分钟限流、OpenAI / DeepSeek / 通义千问 / Kimi / GLM / 豆包 / 混元 / MiniMax / Gemini / Grok / Mistral / Ollama / LM Studio 预设与 Responses API；创建者与本机 Bot 对话走本地直通，配合本机模型可完全离线使用；Bot 回复严禁降级邮箱。

### 3. 媒体、贴纸与头像系统

- **纯 Rust 图像编解码**：普通聊天图自动按 1280px JPEG Q82 压成清晰小图（亦支持勾选「原图」）；静态贴纸最长边 768px 优先保留文字锐度与透明通道；头像独立约束在 ≤ 28 KiB 方形 PNG 并支持签名资料同步与分片按需拉取。
- **Lottie 动效贴纸**：支持内置动效贴纸（仅传资源 ID）与 `.tgs` / Gzip JSON 自定义动效贴纸，离开可视区域自动暂停以降低功耗。
- **私聊送达状态**：双向好友收到并落盘私聊消息后自动回传加密送达回执（单勾 / 双勾 / 问号状态清晰区分）。

### 4. Telegram 风格界面、MD3 分割线与主题工坊

- **现代 Telegram 交互**：4 槽悬浮毛玻璃胶囊底栏、三胶囊聊天顶栏（支持原地平滑展开搜索与跨历史跳转）、宽屏双栏自适应布局、全局统一 Material Design 3 `outlineVariant` 1dp 分割线。
- **主题工坊**：
  - **8 套日/夜双态完整主题包**：电报日夜、经典青绿、极夜纯黑（AMOLED）、星云紫韵、森语翠林、晚霞琥珀、樱花绯红、极光冰蓝；
  - **双色对角渐变气泡** 与 **12 款双色强调色**；
  - **9 款四角融合渐变壁纸** + **4 种纯矢量暗纹**（经典涂鸦 / 星空微尘 / 几何极简 / 纯净无纹，支持 0%～100% 强度调节）+ **本地照片壁纸与毛玻璃虚化**；
  - 字号倍率、气泡圆角、头像圆角、消息秒数与列表分割线开关，顶部实时预览并支持一键恢复默认。

### 5. 极致轻量与本地安全架构

- **Rust 核心**：纯 `rustls`（零 OpenSSL），`opt-level = "z"` + ThinLTO 编译为单一动态库，后台固定 2 工作线程。
- **有界存储与缓存**：SQLite WAL + FTS5 本地搜索 + 每会话 200 条有界内存窗口 + SHA-256 内容寻址 LRU 媒体缓存（默认 128 MiB 配额，可一键清缓存保留文字与头像）。
- **多账号隔离与加密保险箱**：每个账号独立目录 `accounts/<pubkey>/`；私钥与邮箱授权码绝不明文落库，统一加密存于 `secrets.vault`（Windows 使用系统 DPAPI 保护主密钥，Android / Linux 使用应用私有沙箱 `0600` 加密保险箱），支持应用锁 PIN 与 `.qqebackup`（PBKDF2-HMAC-SHA256 + XChaCha20-Poly1305）完整加密迁移备份。

---

## 项目结构

```text
QQectomy/
├── lib/
│   ├── api/                 # 应用状态控制器、模型、头像/Lottie 处理
│   ├── features/ai/         # 独立 Bot 管理网关、多模型客户端与配置页
│   ├── ffi/                 # Dart ↔ Rust C ABI 桥接与命令常量
│   └── ui/
│       ├── pages/           # 首页、聊天页、联系人、个人资料与设置子页
│       ├── prefs/           # 外观与主题偏好持久化
│       ├── theme/           # 8 套主题调色板、强调色与 MD3 ThemeData
│       └── widgets/         # 气泡、壁纸/暗纹、毛玻璃组件、媒体查看器等
├── rust/qqectomy_core/src/
│   ├── engine/              # 核心编排：路由、投递管道、入站、社交控制、独立 Bot
│   ├── nostr/               # NIP-17/59 编解码、多中继连接池、代理传输、批次回执
│   ├── p2p/                 # 双栈 STUN/NAT 探测、打洞、会话加密与文件分块传输
│   ├── storage/             # SQLite WAL / FTS5 / 联系人 / 分片与媒体缓存
│   ├── vault.rs             # 跨平台加密凭据保险箱与 PIN 锁
│   ├── backup.rs            # .qqebackup 认证加密完整备份/恢复
│   └── media_codec.rs       # 纯 Rust 图片/贴纸压缩与 EXIF 方向校正
├── test/                    # Flutter 单元与组件测试
└── .github/workflows/       # GitHub Actions 自动化测试与 Android / Windows 发布流
```

---

## 快速配置

### QQ 邮箱兜底（可选）

1. 登录网页版 QQ 邮箱 → **设置 → 账户** → 开启 **IMAP/SMTP 服务**，生成 **16 位授权码**（不要填写 QQ 登录密码）。
2. 打开 QQectomy → **设置 → 邮箱兜底通道** → 点击 **一键填入 QQ 邮箱参数**（自动填入 `imap.qq.com:993`、`smtp.qq.com:465`），输入邮箱与授权码并保存。
3. 为好友同时绑定 `npub` 与邮箱后，日常消息自动走 P2P / Nostr，大文件或中继全断线时自动无缝降级邮箱。

### 创建你的第一个独立 Bot

1. 打开 **设置 → 我的 Bot**（或首页右上角新建菜单 → **我的 Bot**），点击 **创建独立 Bot 账号**。
2. 填写 Bot 名称后，系统会自动生成独立 `npub/nsec` 并加入联系人列表。
3. 在详情页选择模型服务商（支持云端 API 或本机 Ollama / LM Studio）、配置触发权限与每日额度并启用，即可直接点击 **发消息** 私聊，或展示 **名片二维码** 让好友添加。

---

## 云端构建与发布（GitHub Actions）

本项目通过 [android-release.yml](.github/workflows/android-release.yml) 在 GitHub Actions 上自动执行：

1. **自动化测试**：Rust 单元测试（`cargo test`）与 Flutter 静态分析/测试（`flutter analyze` + `flutter test`）。
2. **Android ARM64 正式构建**：复用预装 NDK 交叉编译 `libqqectomy_core.so` 并打包 `QQectomy-arm64-release.apk`。
3. **Windows AMD64 构建**：编译原生 `qqectomy_core.dll` 与 Flutter Windows Release 产物并打包。
4. 推送 `v*` 标签（如 `git tag -a v1.0.3 -m "Release v1.0.3" && git push origin main v1.0.3`）时自动创建 GitHub Release 并挂载双端安装包。

---

## 账号安全与隐私边界

- **谁持有 `nsec` 谁控制账号**：无中心服务器找回密码，请务必妥善备份主账号 `nsec` 或导出 `.qqebackup` 加密备份；独立 Bot 的 `nsec` 可在 Bot 详情页经二次确认（及应用锁 PIN）单独导出迁移。
- **多设备与删除边界**：将同一 `nsec` 导入多台设备目前按手工同步方式使用；本地删除账号不会清除公共 Relay、对方设备或邮箱服务器中已存在的历史副本。
- **AI 模型边界**：启用 Bot 后，发送给外部大模型接口的提示词内容将超出端到端聊天加密范围；若对隐私高度敏感，建议搭配本机 Ollama / LM Studio 模型使用。

---

## 致谢（Acknowledgments）

QQectomy 的诞生离不开以下优秀开源项目、协议标准与社区的启发和支撑，在此向所有作者与维护者致以诚挚感谢：

### 设计与交互灵感
- **[Telegram](https://telegram.org/)** — 深度参考了 Telegram Android / Desktop 在聊天交互、悬浮毛玻璃顶底栏、原地搜索、主题工坊（渐变气泡、四角融合渐变壁纸与矢量暗纹）以及 `@BotFather` 独立 Bot 账号体系上的优秀设计与工程美学。
- **PenguinChat** — 提供了早期 Telegram 风格列表单元格（Section / Row / Group）的 Flutter 实现参考。
- **[Material Design 3](https://m3.material.io/)** — 参考了 MD3 在 `outlineVariant` 分割线、分段选择控件（`SegmentedButton`）与无障碍排版上的规范。

### 协议、网络与 P2P 架构
- **[Nostr Protocol](https://github.com/nostr-protocol/nips)** — 提供了简洁开放的去中心化社交与端到端加密消息规范（NIP-01、NIP-17、NIP-42、NIP-44、NIP-59、NIP-77）。
- **[rust-nostr (`nostr-sdk`)](https://github.com/rust-nostr/nostr)** — 为 QQectomy 的多中继连接池、NIP-42 自动鉴权、`kind: 10050` 收件箱路由与 NIP-77 Negentropy 增量同步提供了高质量的 Rust 底座。
- **[EasyTier](https://github.com/EasyTier/EasyTier)** — 为 QQectomy 的 P2P NAT 类型探测、双栈 IPv6/STUN/对称打洞与弱网自适应传输提供了宝贵的架构参考。

### 动效资源
- **[GardenDenpa Lottie](https://gardendenpa.cn/lottie/)** — 提供了精美的内置 Lottie 动效贴纸资源。

### 核心开源框架与依赖库
- **Flutter & Dart 生态**：[Flutter](https://flutter.dev/)、[Riverpod](https://riverpod.dev/)、[media_kit](https://github.com/media-kit/media-kit)、[extended_image](https://github.com/fluttercandies/extended_image)、[lottie-flutter](https://github.com/xvrh/lottie-flutter)、[qr_flutter](https://github.com/theyakka/qr.flutter)、[record](https://github.com/llfbandit/record)、[file_selector](https://pub.dev/packages/file_selector)、[path_provider](https://pub.dev/packages/path_provider)、[url_launcher](https://pub.dev/packages/url_launcher)、[open_filex](https://pub.dev/packages/open_filex)。
- **Rust 生态**：[Tokio](https://tokio.rs/)、[rusqlite](https://github.com/rusqlite/rusqlite)、[rustls](https://github.com/rustls/rustls)、[tokio-tungstenite](https://github.com/snapview/tokio-tungstenite)、[RustCrypto](https://github.com/RustCrypto)（`k256`、`chacha20`、`chacha20poly1305`、`sha2`、`hmac`、`hkdf`）、[lettre](https://github.com/lettre/lettre)、[mail-parser](https://github.com/stalwartlabs/mail-parser)、[image-rs](https://github.com/image-rs/image)、[flate2](https://github.com/rust-lang/flate2)、[serde](https://serde.rs/)。

### 公共基础设施与社区
- 感谢全球免费运营与维护公共 **Nostr Relay** 与 **STUN** 服务器的社区志愿者，让零服务器通信成为可能。
- 感谢每一位参与测试、提出代码审计意见与体验反馈的朋友。
