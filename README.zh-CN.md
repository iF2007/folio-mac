<div align="center">

# Folio

**支持离线与在线文档 OCR、以及划线后离线与在线大模型问答的 Apple Silicon PDF / 图片 / EPUB 阅读器。**

既可离线使用 OvisOCR 3.0、MinerU 4.5.6 和 Apple Vision 解析文档文字、表格与公式，也可接入云端 OCR 接口。阅读时划线或框选 PDF 区域，即可调用本地大模型（oMLX、llama.cpp、mlx-lm、Ollama）或云端大模型（GPT、Claude、Gemini、DeepSeek 及自定义网关）进行伴读问答与翻译。

**[English](README.md) | [简体中文](README.zh-CN.md)**

<p>
  <a href="https://github.com/windowsxd7/folio-mac/releases">
    <img alt="Release" src="https://img.shields.io/badge/release-v0.2.0-2563EB?style=for-the-badge&logo=github&logoColor=white" />
  </a>
  <img alt="离线与在线 OCR" src="https://img.shields.io/badge/OCR-%E7%A6%BB%E7%BA%BF_%26_%E5%9C%A8%E7%BA%BF-059669?style=for-the-badge" />
  <img alt="离线与在线 LLM" src="https://img.shields.io/badge/LLM-%E7%A6%BB%E7%BA%BF_%26_%E5%9C%A8%E7%BA%BF-4338CA?style=for-the-badge" />
  <img alt="macOS Apple Silicon" src="https://img.shields.io/badge/macOS_14%2B-Apple_Silicon_%28arm64%29-111827?style=for-the-badge&logo=apple&logoColor=white" />
  <img alt="License MIT" src="https://img.shields.io/badge/license-MIT-4B5563?style=for-the-badge" />
</p>

<p>
  <img alt="Tauri 2.13" src="https://img.shields.io/badge/Tauri-2.13-24C8DB?style=flat-square&logo=tauri&logoColor=white" />
  <img alt="Rust 1.94+" src="https://img.shields.io/badge/Rust-1.94%2B-CE422B?style=flat-square&logo=rust&logoColor=white" />
  <img alt="React 19" src="https://img.shields.io/badge/React-19.3-61DAFB?style=flat-square&logo=react&logoColor=0B1220" />
  <img alt="TypeScript 6" src="https://img.shields.io/badge/TypeScript-6.0-3178C6?style=flat-square&logo=typescript&logoColor=white" />
  <img alt="SQLite FTS5" src="https://img.shields.io/badge/SQLite-WAL_%2B_FTS5-003B57?style=flat-square&logo=sqlite&logoColor=white" />
  <img alt="MCP 只读服务" src="https://img.shields.io/badge/MCP-%E6%9C%AC%E6%9C%BA%E5%8F%AA%E8%AF%BB-7C3AED?style=flat-square" />
</p>

[下载发布包](https://github.com/windowsxd7/folio-mac/releases) · [OCR 基准测试](docs/OCR_BENCHMARK.md) · [项目架构](PROJECT.md) · [打包发布指南](docs/RELEASE.md) · [从源码构建](#从源码构建)

</div>

Folio 运行在搭载 Apple 芯片的 Mac 上（macOS 14 及以上，建议 16 GB 统一内存）。你可以为不同任务自由指定本地或云端引擎，也可以开启离线锁将全部请求限制在本机。界面默认为简体中文，点击右上角地球图标可随时切换为 English。

## 核心特点

- **离线与在线 OCR 统一接入。** 本地支持 PDFKit、Apple Vision（macOS 26 及以上直接用 ANE 提取结构化表格与列表）、**OvisOCR 3.0（本地 Metal）** 和 **MinerU 4.5.6（本地 ONNX）**；云端支持 Mistral OCR、PaddleOCR-VL 1.8、MinerU Cloud、Azure Document Intelligence、LlamaParse、Reducto 和 TextIn。
- **离线与在线 LLM 按任务分配。** **伴读问答**、**视觉框选问答**、**交错双语翻译**、**语义向量** 和 **语义重排** 均可运行在 oMLX、llama.cpp、mlx-lm、mlx-vlm 或 Ollama，也可接入 GPT、Claude、Gemini、DeepSeek、Kimi、Qwen、混元、豆包、GLM、OpenRouter、Google 翻译以及自定义 OpenAI 兼容或 Anthropic Messages 网关。
- **离线锁与密钥加密。** 选择 **本地离线** 预设会切回本地模型并阻止所有非本机回环的网络请求。API Key 经 macOS 钥匙串支持的加密库保存在本机。
- **完整的阅读与笔记流程。** 支持 PDF **分屏** 与 **画中画** 阅读、EPUB 沙箱预览、SQLite FTS5 全文搜索、伴读引用跳转原文、翻译时保护 LaTeX 公式、本地 `.mdx` 词典查词、Markdown 摘录导出以及本机只读 MCP 服务。

## 界面预览

以下截图为 Folio v0.2.0 英文版界面。

### 阅读：PDF 分屏对照与划线操作

左侧显示原版 PDF，右侧重排还原标题层级与段落换行。点击文本块可与原页双向高亮定位，划线后直接浮现 **问伴读**、**摘录**、**查词**、**复制** 与 **复制 Markdown** 操作栏。

![阅读：PDF 分屏对照与划线操作](docs/screenshots/reader-pdf-en.jpg)

### 阅读：中英图片 OCR 对照

直接打开图片即可在 **分屏** 视图中用离线或在线 OCR 提取中英文文字并左右对照阅读。

![阅读：中英图片 OCR 对照](docs/screenshots/reader-image-en.jpg)

### 服务与模型：预设与概览

提供四种场景预设（**本地离线**、**本地优先**、**云端优先**、**自定义**）。**内存与运行状态** 默认展开，按电脑总内存显示实时占用、预估峰值和 **安全线** 竖线，右上角提供手动刷新、自动刷新暂停/开启及 `1s` 至 `30s` 间隔选择（默认 `2s`）。下方配置模型下载源、PyPI 镜像与代理模式。

![服务与模型：预设与概览](docs/screenshots/overview-en.jpg)

### 服务与模型：引擎与供应商

内置 28 个供应商并支持添加自定义云端网关。左侧列表提供 6 档状态圆点图例（**运行中**、**已启用**、**已就绪未启用**、**有缺项**、**未下载**、**未启用**），每个分组内按活跃度降序排列；左侧栏默认宽度 `316px` 并支持拖拽调整（`240px` 至 `480px`）；隐藏磁盘上不存在且暂不支持的本地模型，并在受支持的本地模型名称下方显示用途备注。

![服务与模型：引擎与供应商](docs/screenshots/providers-en.jpg)

### 服务与模型：模型分配

只展示 7 项已实现的任务（**OCR / 文档解析**、**伴读问答**、**视觉框选问答**、**交错双语翻译**、**语义向量**、**语义重排**、**快速查词**）。选择 **跟随伴读问答** 会复用上方 **伴读问答** 的供应商与模型。所有下拉框及选项均支持悬停 `100 ms` 显示完整文字。

![服务与模型：模型分配](docs/screenshots/routing-en.jpg)

### 顶部快捷切换弹窗

在任意页面点击顶部栏右侧的 **模型分配** 按钮即可快速切换各任务引擎，无需跳转设置页。在 **阅读** 页面打开该弹窗时，已启用行会显示重跑按钮，方便立即重新解析、重译或重新问答。

![顶部模型分配快捷弹窗](docs/screenshots/quick-routing-en.jpg)

## 支持的引擎与供应商

| 类别 | 离线（本地） | 在线（云端） |
| :--- | :--- | :--- |
| OCR 与文档解析 | Apple Vision（ANE）、PDFKit、OvisOCR 3.0（Metal，约 703 MiB Q4 + BF16）、MinerU 4.5.6（ONNX CPU，默认 `processing_window_size = 8`）、mlx-vlm | Mistral OCR、PaddleOCR-VL 1.8、MinerU Cloud、Azure Document Intelligence v4、LlamaParse v2、Reducto Parse、TextIn xParse、阿里云百炼、智谱 GLM |
| 对话、视觉与翻译 | oMLX、llama.cpp（Metal）、mlx-lm、mlx-vlm、Ollama、自定义本地网关 | DeepSeek、OpenAI、Anthropic Claude、Google Gemini、Moonshot Kimi、阿里云百炼、腾讯混元、火山引擎豆包、智谱 GLM、Mistral AI、OpenRouter、xAI Grok、Google 翻译（免 API Key）、自定义云端网关 |
| 语义向量与重排 | oMLX（MLX 向量）、llama.cpp（GGUF 向量与重排）、Ollama（向量） | OpenAI、阿里云百炼、腾讯混元 |
| 词典 | 本地 `.mdx` 词典（MDict v1.2 / v2.0） | 无 |

**引擎与供应商** 左侧列表使用圆点与徽章区分状态：

| 圆点 | 名称 | 含义 |
| :---: | :--- | :--- |
| ![运行中](https://img.shields.io/badge/%E2%97%8F_%E8%BF%90%E8%A1%8C%E4%B8%AD-059669?style=flat-square) | 运行中 | 本地服务进程或 `.mdx` 词典正在运行。 |
| ![已启用](https://img.shields.io/badge/%E2%97%8F_%E5%B7%B2%E5%90%AF%E7%94%A8-1D4EB8?style=flat-square) | 已启用 | 已被 **模型分配** 选用且状态正常。 |
| ![已就绪未启用](https://img.shields.io/badge/%E2%97%8F_%E5%B7%B2%E5%B0%B1%E7%BB%AA%E6%9C%AA%E5%90%AF%E7%94%A8-0F766E?style=flat-square) | 已就绪未启用 | 本地权重已下载或云端凭据已保存，当前未选用。 |
| ![有缺项](https://img.shields.io/badge/%E2%97%8F_%E6%9C%89%E7%BC%BA%E9%A1%B9-B45309?style=flat-square) | 有缺项 | 已启用但缺部分文件或密钥，或被离线锁限制。 |
| ![未下载](https://img.shields.io/badge/%E2%97%8B_%E6%9C%AA%E4%B8%8B%E8%BD%BD-64748B?style=flat-square) | 未下载 | 本地模型权重尚未下载到磁盘（虚线圆环）。 |
| ![未启用](https://img.shields.io/badge/%E2%97%8B_%E6%9C%AA%E5%90%AF%E7%94%A8-64748B?style=flat-square) | 未启用 | 未选用、已停止或由外部进程托管（空心圆环）。 |

## 安装

1. 前往 [GitHub Releases](https://github.com/windowsxd7/folio-mac/releases) 将 `Folio_v0.2.0_aarch64.dmg`（或 `Folio_v0.2.0_aarch64.app.tar.gz`）和 `SHA256SUMS.txt` 下载到同一目录。
2. 校验文件 SHA-256。

	```bash
	asset='Folio_v0.2.0_aarch64.dmg'
	awk -v asset="$asset" '$2 == asset' SHA256SUMS.txt | shasum -a 256 -c
	```

3. 将 `Folio.app` 拖入 `/Applications`，然后移除隔离属性。发布包使用 ad-hoc 签名（`--pagesize=4096`）。

	```bash
	xattr -dr com.apple.quarantine /Applications/Folio.app
	# 若系统仍拦截启动，再执行：
	xattr -cr /Applications/Folio.app
	```

## 界面操作与快捷键

左侧主导航栏（**资源库**、**阅读**、**摘录**、**设置**）默认展开（`108px`），底部可折叠为图标模式（`48px`），重启后记住上次状态。右上角语言菜单（含国旗图标和 `简体中文` / `English` 原名）与外观主题菜单共用统一下拉样式。

| 快捷键 | 功能 |
| :--- | :--- |
| <kbd>⌘</kbd>+<kbd>O</kbd> | 导入 PDF、EPUB 或图片 |
| <kbd>⌘</kbd>+<kbd>F</kbd> | 文档内搜索 |
| <kbd>⌘</kbd>+<kbd>\\</kbd> | 切换 PDF **分屏** / **画中画** |
| <kbd>⌘</kbd>+<kbd>L</kbd> | 开关 **伴读** 面板 |
| <kbd>⌥</kbd> + 拖曳 | 框选 PDF 区域发起 **视觉框选问答** |
| <kbd>⌘</kbd>+<kbd>K</kbd> | 打开命令面板（切换语言、主题、预设与页面） |
| <kbd>⌘</kbd>+<kbd>,</kbd> | 打开 **设置** |
| <kbd>Esc</kbd> | 关闭当前弹窗、划词栏或搜索栏 |

## 从源码构建

需要 Apple 芯片 Mac（macOS 14+）、Xcode Command Line Tools、Rust 1.94+ 以及 Node.js 22.22.2+（22.x 系列）。

```bash
npm ci
npm run tauri dev
```

执行格式检查、Clippy、Rust 与前端测试、Release 打包及 `--pagesize=4096` 签名校验：

```bash
./scripts/verify_local_mac.sh --build-app
```

## 相关文档

| 文档 | 内容 |
| :--- | :--- |
| [PROJECT.md](PROJECT.md) | 目录结构、运行时约定、编译配置与默认值 |
| [docs/OCR_BENCHMARK.md](docs/OCR_BENCHMARK.md) | Apple M5 引擎耗时、包体积对比与复现命令 |
| [docs/RELEASE.md](docs/RELEASE.md) | 打包、签名、版本号对齐与发布流程 |
| [tests/ocr_cases/README.md](tests/ocr_cases/README.md) | `CC0-1.0` 合成测试集与已提交结果 |
| [LICENSE](LICENSE) | MIT 许可证 |
