# WispMusic

使用 Rust 与 GPUI 构建的原生音乐客户端。仓库根目录就是 Cargo workspace 根目录，默认包与应用二进制均为 `wisp`。

本文件是编码代理的工作约定。当前源码与用户当次明确指令优先于继承而来的文档。

## 产品范围

- Windows 优先的桌面音乐播放器：本地文件、WASM provider 插件、搜索、歌单、专辑、歌手、电台/FM、队列、歌词、资料库、历史、主题、托盘与桌面歌词。
- 宿主拥有插件 ABI/runtime、UI、播放引擎、状态与持久化；provider 业务逻辑放插件，不进入 `views`，也不在宿主写 provider 特判。
- 宿主内置歌词源与网易云解灰链是明确保留的能力。
- 不恢复已删除的下载、外部 scrobbling、多人共享收听 Session。`state::Session` 是账号/会话状态，不是共享收听。
- 除用户明确重新授权外，不采纳 Apple、YouTube 等外部平台专项上游改动，也不为它们做推测性 ABI 扩展。
- `reference/` 只作参考。跨栈参考只取协议、字段、算法与交互行为，不嵌入 Electron、Node 或 Tauri 运行时。

## Workspace 结构

```text
src/crates/
  wisp                 二进制：启动、窗口、actions、资源、HTTP shim、托盘、任务栏
  views                GPUI 页面、外壳、chrome、弹窗与视图局部状态
  state                GPUI Entity、异步编排、设置、会话、队列、播放
  logic                纯队列、电台与歌词规则；不依赖 GPUI
  music                provider/播放 trait、领域模型、链接、Vault；不依赖 GPUI
  sound                解码、流式读取、DSP、输出、EQ、频谱、变速与歌曲过渡
  engine               通用 Tokio + 音频线程播放引擎
  lyrics               LRC/TTML 解析、排序、整形与逐字时间兜底
  local                本地 provider、扫描、标签、本地歌词与文件播放
  host-sources         宿主内置歌词源与解灰链
  wasm-provider        插件目录、WASM provider adapter、worker 与热切换
  wisp-plugin-api      版本化 WASM SDK；只依赖 serde，禁止 unsafe
  wisp-plugin-host     Wasmtime runtime、host imports、资源限制与策略代理
  wisp-plugin-pack      .wisp 容器、签名、安装、回滚与 CLI
  storage              state.sqlite 与 cache.sqlite schema/连接
  paths                便携数据根、平台目录回退与迁移
  ui                   设计系统与可复用 GPUI 控件；不持有业务状态
  router               页面目标与内存导航历史
  input                全局 action、快捷键定义与用户覆盖
  i18n                 Fluent 资源、语言选择与回退
  icons                图标包注册与运行时插件图标
  embed                构建期嵌入文件的 build.rs 辅助库
  cli                  clap 参数、单实例协议与 shell completions
  webview              使用临时会话的原生登录浏览器
src/assets/            构建期内嵌的字体、图标、主题、翻译与其他资源
src/vendor/           vendored 路径依赖（如 soundtouch-rs），不是 workspace 成员
xtask/                release 构建、staging 与 NSIS 打包
installer/            Windows 每用户安装/卸载脚本
scripts/              发布、更新日志与字体维护脚本
```

`Cargo.toml` 是 workspace 的权威清单。build script 依赖 `CARGO_MANIFEST_DIR` 定位到 `src/crates/<crate>`，再访问 `src/assets/`。

### 依赖方向

保持既有分层：

```text
wisp -> views -> state -> logic -> music -> sound
state -> local / wasm-provider / storage / webview / host-sources
local / wasm-provider -> engine -> music / sound
views -> ui / router / input
ui -> i18n / icons
wasm-provider -> wisp-plugin-api / wisp-plugin-host / wisp-plugin-pack
```

- `logic`、`music`、`lyrics`、`wisp-plugin-api` 不得依赖 GPUI。
- `ui` 不得依赖 `music`、`state` 或 `views`。
- `state` 通过 `music::{Player, PlaybackFactory, PlaybackEvents}` 使用播放能力，不直接依赖 `engine`；`local` 与 `wasm-provider` 提供具体 `Fetch`/factory。
- 当前依赖并非完全单向：`views` 与 `state` 都直接依赖 `wasm-provider`，`views` 还直接使用 `reqwest`。不要因为已有例外就继续新增反向依赖。
- `state::Playback` 是应用层唯一播放驱动者。视图与 CLI 命令必须经过它，不能由视图直接驱动 `Player`。

## 线程与异步

- GPUI 主线程负责窗口、Entity、事件循环与渲染；同步重活不得留在主线程。
- 网络与阻塞 I/O 运行在共享 Tokio `Io` runtime。需要把结果写回 Entity 时优先使用 `Io::load`，保存返回的 `Task`，并取消被取代的任务。
- 不得在 GPUI executor 上直接 poll reqwest。自定义 DNS resolver 与 `wisp::http::Client` 的作用就是把网络工作保持在 Tokio。
- 音频运行在独立 playback/audio 线程。实时路径不得新增 JSON 解析、mixer 构建、SoundTouch 校准、无界分配或阻塞 I/O。
- 从 GPUI 回调同步调用原生窗口 API 可能重入 GPUI。应延后执行或投递自定义窗口消息，不要逐帧同步调用 `SetWindowPos`。
- provider 的 WASM worker 一次只执行一个 op。高优先级调用可以插队，但不能抢占运行中的 op；大结果必须分页或拆分。

## 状态、队列与持久化

- 用户主动偏好写 `settings.json`；自动变化的运行时状态写 `state.sqlite` 的 `app_state.runtime`，两者不得混写。
- 队列/会话快照按 provider 隔离。启动或切 provider 时，不得用空队列覆盖已保存的 resume。
- 播放位置与 `LiveClock` 必须使用与引擎一致的 applied tempo 口径。
- 可播放性、VIP、付费是不同概念。付费灰卡不得进入可播放路径。
- 日志必须保留失败阶段：provider 无流、解灰候选不可用、最终无可用流，不能全部折叠成同一个泛化错误。
- 源格式可播放时优先直接播放，不要因为格式不熟悉就提前转码。
- 修改 upcoming 顺序、随机/循环或曲末睡眠时，必须核对 armed/running 过渡的取消语义；segue 期间修改队列不是纯 UI 操作。

## Provider 与 WASM 规则

- 新 provider 逻辑放插件。宿主只提供通用桥接与明确保留的 built-in，不在 catalog 中新增网易云/酷狗原生特判。
- flat 包位于数据根的 `plugins/`。`<id>.current` 选择活动版本，`<id>.disabled` 禁用插件；继续兼容旧 `<slug>/CURRENT/<version>/` 布局。
- ABI 1.0 使用 4 字节 little-endian 长度 + UTF-8 JSON，单次 reply 上限 4 MiB。修改 DTO、manifest、host import、opcode 或包格式时，必须同时核对宿主与真实插件包。
- 歌单、专辑、资料库与聚合首页必须分页。长 op 会堵住该 provider 后续所有调用，包括播放与搜索。
- 首页 parts 是多次独立调用，宿主先累计部分结果，再发布完整 `Feed`。
- 当前应用内安装/加载接受未签名包并跳过 publisher 签名验证，但仍校验容器、manifest、ABI 与 entry digest；不得描述为“强制签名分发”。
- 同 slug 热切换可能复用已有 `SessionHost`。secret/storage 继承属于当前信任模型，不得声称 secret 已按包版本隔离。
- `PolicyHost` 只保护插件 HTTP broker；插件返回的媒体 URL 由宿主在 broker 外直接拉取。新增网络路径必须显式限制 host/scheme/地址与数据大小。
- 不得记录或提交 cookie、token、私钥或真实账号数据。登录诊断只记阶段、字段名/长度与状态码。

## UI、渲染与无障碍

- 新增控件前先查 `ui` 与 `views/src/shared`。通用行为优先扩展现有 builder，不写近似兄弟控件。
- 颜色、圆角、间距与字号从 `Theme`/`Metrics` 读取。字面像素值只用于局部、不随缩放变化的细节，并应定义为模块常量。
- 使用 `ui::Room` 与 `Chrome::content`/`Chrome::room` 判断布局，不得直接依赖 raw viewport。
- 所有用户可见文案来自 `src/assets/i18n/` 的 Fluent。新增英文 key，构造函数只存 key，在 `render` 中解析；日志与错误 context 使用英文。
- 每个交互节点都需要稳定 `.id()`、`.role()` 与 Fluent 解析的可访问名称。列表行使用稳定身份和位置/数量元数据，不使用裸行号。
- 纯图标 `ui::Button` 至少提供 `label`、`name`、`tooltip` 之一；缺失时 debug 构建会在主线程断言 panic。
- 新增或修改基础控件时，扩展 `src/crates/ui/tests/a11y_tree.rs`。
- `div()` 默认是 block layout。固定头/底栏加 `flex_1` 内容时，父级必须显式 `.flex().flex_col()`。
- 窗口展开/收起只 resize 一次；连续动画使用元素尺寸动画，不排队逐帧原生 resize。
- 圆角透明窗复用既有 DWM/backdrop 路径，不用 `SetWindowRgn` 做圆角。
- 透明窗的边框、阴影、圆角与命中测试是独立层。真点击穿透需要 GPUI hit-test 处理、layered/transparent 样式与 frame change；只设 `WS_EX_TRANSPARENT` 无效。
- 不得在 render 中直接调用 `window.focus`；应延后执行并加 stale guard。
- 空的自绘文本输入框必须保留布局以定位 IME 候选窗，并自行绘制光标。

## 资源、测试与日志

- 资源在构建期嵌入。图标放对应 `src/assets/icons` 包，字体放 `src/assets/fonts`，翻译放 `src/assets/i18n`。
- 不手改生成产物；从源文件或负责生成它的脚本重新生成。当前维护脚本以 `scripts/` 实际存在项为准，不编造脚本名。
- 测试通常是被覆盖文件底部的 `#[cfg(test)] mod tests`。除非用户要求，不新增测试套件；但必须保持相关既有测试通过，新基础控件必须补 a11y 覆盖。
- 开发数据在仓库根 `wisp/`；安装版在 exe 同级 `wisp/`。日志是 `wisp/wisp.log`，不是仓库根 `log/`。
- `SONORA_LOG` 控制磁盘 filter，`RUST_LOG` 控制台 filter。缺少日志行可能是 filter 或旧构建问题，不等于逻辑未执行。
- 排查“仍存在”时，先对齐 exe mtime、日志 PID/时间与配置 mtime，再改代码。第一条 `panic:` 才是有效起点。
- 本机已知 DirectX debug SDK 与损坏系统字体告警不自动等于 Wisp 回归；先确认进程存活与真实 panic/error。

## 构建与检查

在仓库根目录执行。Rust 1.100.0 与 Edition 2024 由 `rust-toolchain.toml` 固定。

```powershell
cargo run -p wisp
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build-installer
```

- `cargo build-installer` 构建 release、暂存 `wisp.exe`、运行 NSIS，产出 `target/installer/WispMusic-<version>-setup.exe`。
- provider 插件不随安装包分发。
- 主程序构建/检查/测试不需要 Node；发布脚本使用 Node。
- 默认不运行整 workspace `cargo fmt`。本仓历史上多次因递归 rustfmt 带入无关格式改动；确需格式化时只处理单个叶子文件，加 `skip_children=true`，并逐块复核 diff。
- 日常迭代不主动构建正式 release 产物；用户点名构建/发布时，必须验证最终产物，不能只看源码 diff。
- 运行中的 `target/debug/wisp.exe` 可能锁住输出。不得杀用户进程；使用独立 `--target-dir`，或请用户关闭程序。未比对 SHA 前，不得把 deps 中的 exe 当成新产物。
- 未实际通过就不得声称 Clippy 干净。基线 `1181ca8` 的严格 Clippy 在 `src/crates/paths/src/lib.rs:27` 因冗余克隆失败。

## 发布与更新日志

- `.github/workflows/CHANGELOG.md` 是用户可见发布说明的来源。
- 发布前把 `## 未发布` 改成 `## vX.Y.Z`；每条一句话，只写用户可感知行为。已发布段落保持冻结。
- 版本号以根 `Cargo.toml` 为准；`Cargo.lock`、NSIS 兜底版本与更新日志必须一致。
- 推送 `v*.*.*`（可带 `-` 预发布后缀）tag 触发 `.github/workflows/release.yml`：预检标签与 `Cargo.lock` → 构建安装包 → 发布 GitHub Release 与 CNB updater 并清理旧版本。也可在 Actions 页面手动运行并填 `release_tag` 重跑已有 tag；留空则只构建所选 ref、不发布。发布密钥只注入 `release` environment 的 publish job。
- CI 不运行 check/test/clippy/fmt，打 tag 前必须本地完成必要检查。
- 不得移动已发布 tag。移动本地 tag、推送、发布与破坏性清理都需要用户明确授权。

## GPUI 依赖

`gpui` 与 `gpui_platform` 在根 `Cargo.toml` 中固定到同一个 `sonorahq/gpui` fork 提交。优先把改动合入 fork，并同步移动两个 rev。本地路径 `[patch]` 仅用于调查，除非用户明确要求，不提交 patch，不随意添加 submodule 或 vendor 整个 fork。

## 代码风格

- 公开行为或调用约束不直观时，用一到两句朴素英文/中文说明即可；不要复述显而易见的代码，也不要写当前任务叙事。
- 先 `use gpui::prelude::*`，再显式导入；适当时匿名导入 trait。
- 优先 early return、let-else、`.when()`、`.when_some()` 与 `map()`，避免深层分支。
- 边界使用 `anyhow::Result` 与小写 `.context("cannot …")`；日志加子系统前缀，如 `playback:`。
- workspace 依赖加到根 `[workspace.dependencies]`，保持 SDK/host 分层。
- 改动保持最小、可回退；不添加推测性抽象、兼容 shim 或半成品功能。

## 提交与 Pull Request

- 使用 Conventional Commits：`type(scope): description`，祈使句、小写、无尾句号。当前 scope 包括 `views`、`ui`、`music`、`state`、`playback`、`settings`、`router`、`local`、`plugins`、`wasm`、`release`、`docs`。
- 一个逻辑修复或重构一个提交。只 stage 目标路径，并检查 index，避免夹带无关工作。
- 验证通过后本地提交；未经要求不推送。
- PR 摘要使用简短的 `## 摘要` 与小写祈使句 bullet，描述行为。视觉改动在代码无法判断效果时提供前后截图。

## 交付清单

- [ ] 范围符合请求，无无关重构或格式噪音。
- [ ] 相关检查/测试已运行；失败与 ignored 项如实汇报。
- [ ] 除非用户明确要求真机自动化回归，UI 交互与手感交给用户；交付时给出 exe 路径、分支/构建时间、复现步骤、预期日志与预期界面。
- [ ] 新设置项与插件 op 同时接通读写两侧。
- [ ] 未引入凭据、真实用户数据或过时架构描述。
- [ ] 用户要求构建/发布时，结论有最终产物证据支撑。
