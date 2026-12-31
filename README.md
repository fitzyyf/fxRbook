# 阅伴 FxRbook

macOS 原生 PDF / EPUB 阅读器：支持 **有声书多角色伴读** 与 **随读随译 / 左右对照翻译**。

基于 **Rust 2024 + CPUI 0.4.3（winc 技术体系）** 原生绘制，不使用 WebView，不含 Swift 代码（通过 `objc2` 与纯 Rust 调用 macOS 原生能力及网络语音）。

## 界面实拍

| 融合标题栏 + 多角色有声伴读 | 左右对照翻译（点击联动高亮） |
| --- | --- |
| ![多角色伴读](docs/screenshots/companion.jpg) | ![左右对照](docs/screenshots/parallel.jpg) |

![书架](docs/screenshots/shelf.jpg)

## 核心功能

### 1. 阅读
- **PDF**：PDFKit 矢量原生渲染与流式文本双模式、原生书签目录、跨行句级高亮框叠加、点击文字选句、双击从该句朗读；纯图片扫描页在**独立后台线程**运行 Vision OCR 并预读后续两页（主线程不跑 OCR，不会卡死）。
- **EPUB**：自研 OPF / EPUB 3 Nav / NCX 解析、封面提取、英文按单词折行与中文避头标点分页、调字号锚点保持。
- **体验**：融合标题栏（原生红绿黄灯嵌入工具栏，空白处拖动/双击缩放，全屏自动收起灯位）；书架、阅读进度、书签持久化；支持拖入文件与多选导入；书内搜索；暖纸 / 白纸 / 护眼 / 墨夜四种纸张主题。

### 2. 朗读与有声书多角色伴读
- **双语音引擎可切换**（右侧「伴读」→「语音引擎」）：
  - **在线自然声（默认）**：接入免费的 **Edge 神经网络语音**（晓晓、云希、云扬、晓伊、Aria 等自然声线，免 API Key），通过真实词边界时间戳驱动正文逐词高亮；MP3 与词时间戳本地缓存，重播离线秒开。
  - **系统语音（可选）**：macOS `NSSpeechSynthesizer` 自然声线，离线可用；在线语音异常时会自动回退系统语音接着读并提示。
- **多角色分派与微调**：自动解析中英引号与说话人提示语识别角色，自动分配不同性别/音色声线；支持每个角色单独换声线、调语速和音调、「试听」，边听边防抖生效，配音偏好本地记忆。
- **按页 / 连读**：关闭「连读」严格按页朗读读完即停；开启「连读」自动翻页连续播放；支持倍速、定时停止（15/30/45 分钟）。

### 3. 翻译
- **免配置在线（默认）**：Bing 网页通道优先、自动重试与 MyMemory 备用通道，自动识别源语言、磁盘缓存，接口错误串绝不冒充译文。
- **自定义模型**：支持任意 OpenAI 兼容 `/chat/completions` 接口（OpenAI、DeepSeek、通义、本地 Ollama 等），API Key 密码遮罩且只保存在本地配置。
- **左右对照**：点「整页对照」进入左原文、右译文并排视图，点击任意一侧两段同步高亮，段落下方就地展开朗读原文 / 朗读译文 / 重译 / 复制；支持点句精译与译文朗读。


### 4. 自动升级（增量优先，失败自动全量）
- 书架右上角「检查更新」，或启动 5 秒后后台静默检查（离线/已最新均静默不打扰）；发现新版本才在顶部出现一行「立即升级」小胶囊。
- 严格使用与当前版本同基线的增量包（只下载变化部分），重构后逐文件 SHA-256 与 `codesign` 核验；跨版本、增量缺失或损坏时**自动回退官方完整包**。
- 暂存区通过版本与签名校验后原子换入，失败保留原包并自动回滚。发版维护脚本：`./Scripts/release.sh <版本号> "<标题>" [--dry-run]`。

## 打包与运行

环境要求：macOS 14+（Apple Silicon），Rust 1.89+ 工具链。

```bash
# 开发运行（首次自动生成 3 本示例书到应用数据目录）
cargo run

# 打包 dist/阅伴.app（生成图标、ad-hoc 签名并严格校验，不安装到 /Applications）
./Scripts/build-app.sh

# 用 LaunchServices 打开
open "dist/阅伴.app"
```

安装下载版（GitHub Release 的 zip）解压后得到 `阅伴.app`。由于包为 ad-hoc 签名（未使用付费开发者证书公证），首次打开若提示「无法验证开发者」，在 macOS「系统设置 → 隐私与安全性」点击「仍要打开」，或右键图标选择「打开」即可。

## 自测

```bash
# 单元测试 + 无头 UI 点击/几何断言测试
cargo test --lib

# 全目标编译零警告检查
cargo check --all-targets

# 主线程静音实测（volume=0 不发声，验证播放/词同步/暂停继续/缓存）
cargo run --example edge_tts_smoke        # Edge 在线神经声链路
cargo run --example tts_smoke             # 系统语音链路
cargo run --example app_tts_integration   # 整页多角色按页朗读与引擎切换闭环

# 导出示例界面截图到 /tmp/fxrbook_shots
cargo run --example export_previews
```

当前自测基线：45 项测试通过、全目标 0 警告，Bing 在线翻译与 Edge 多角色语音均通过真机实测。

## 快捷键

| 操作 | 快捷键 |
| --- | --- |
| 朗读 / 暂停继续 | `Space` |
| 上一页 / 下一页 | `←` / `→`（或 `PageUp` / `PageDown`） |
| 导入图书 | `⌘O` |
| 书内搜索 | `⌘F` |

## 数据与隐私

- 用户配置、书架进度与缓存存放在 `~/Library/Application Support/FxRbook/`（可用 `--data-dir` 指定独立目录隔离多实例）。
- API Key 仅保存在本地 `settings.json`，不会写入日志或上传第三方。
- 内嵌字体为思源黑体 SourceHanSansSC（SIL Open Font License，见 `assets/fonts/OFL.txt`）。
