<p align="center">
  <img src="crates/zed/resources/app-icon-zedi.png" width="136" alt="Zedi">
</p>

<h1 align="center">Zedi</h1>

<p align="center">
  <strong>比 Zed 多一个 I(DEA)。</strong>
</p>

<p align="center">
  <a href="./README.md">English</a> · <strong>简体中文</strong>
</p>

给 [Zed](https://github.com/zed-industries/zed) 补上那些最常用的 JetBrains 日常交互：Search Everywhere、光标旁查引用 / 选实现 / Quick Definition、Recent Locations、剪贴板历史、Git 变更气泡与选区提交记录、JetBrains 边栏。全部开箱默认，装在旁边不碰原版 Zed。

## 原生 Zed vs. Zedi

| JetBrains 习惯 | 原生 Zed | Zedi（开箱默认） |
| --- | --- | --- |
| **Search Everywhere**（双击 <kbd>Shift</kbd>） | 命令面板 / 各类搜索分开 | 6 合 1 弹窗（`All` / `Types` / `Files` / `Symbols` / `Actions` / `Text`） |
| **Show Usages**（<kbd>Alt</kbd>+<kbd>F7</kbd> / <kbd>Cmd</kbd>+点击） | 新开一整页 Multibuffer | 光标旁浮层，底下带实时代码预览 |
| **Choose Implementation**（<kbd>Cmd</kbd>+<kbd>Alt</kbd>+<kbd>B</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>B</kbd>） | Multibuffer 或大号选择器 | 紧凑声明选择器，一点就跳（边栏也带实现箭头） |
| **Quick Definition**（<kbd>Alt</kbd>+<kbd>Space</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>I</kbd>） | 直接跳走离开当前文件 | 光标下弹窗就地看定义，不挪动光标 |
| **Find 工具窗**（可选） | 每次查找都堆新标签页 | 右侧专用分屏（`adjacent_pane`），反复查找自动复用 |
| **Recent Locations**（<kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd>） | 只有最近文件列表 | 最近看过 / 改过的代码位置 + 预览，再按一次只看改过的 |
| **Paste from History**（<kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>V</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>V</kbd>） | 只有系统当前剪贴板 | 最近 50 条复制 / 剪切历史，支持搜索与预览粘贴 |
| **Git 变更气泡 & 选区历史** | 行间展开 Diff；只有整文件历史 | 浮动气泡预览与回滚 + 右键 `Show History for Selection` |
| **JetBrains 边栏** | 断点单独占一列，无实现箭头 | 点行号打断点 + 整行底色、Git 条贴近代码、边栏实现跳转箭头 |
| **Run Anything & 书签** | 快捷键不同 | 双击 <kbd>Ctrl</kbd> 运行任务；<kbd>F3</kbd> / <kbd>Alt</kbd>+<kbd>F3</kbd> / <kbd>Cmd</kbd>+<kbd>F3</kbd>（Linux/Win 为 <kbd>F11</kbd>） |
| **与官方 Zed 共存** | — | 独立 `Zedi.app`、`~/.config/zedi`、`zedi` CLI 与 `zedi://` |

## 新增与改动

### Search Everywhere

双击 <kbd>Shift</kbd>（`search_everywhere::Toggle`），六个标签页装进同一个框：**All**、**Types**、**Files**、**Symbols**、**Actions**、**Text**。按 <kbd>Tab</kbd> / <kbd>Shift</kbd>+<kbd>Tab</kbd> 切换，**All** 会按类型分组。

- 什么都不输时，**All** 和 **Files** 直接列最近打开的文件，**Actions** 列所有可用命令和快捷键。
- 文件、命令和项目内 LSP 符号都支持模糊匹配（支持 `foo::Bar` 这种路径写法），外部依赖和被忽略的文件不会跑来刷屏。
- **Text** 标签页直接搜项目里的文本行，回车精准定位到对应行和列。
- <kbd>Enter</kbd> 直接开固定标签页（不是一跳就被顶掉的 preview tab）或执行命令；<kbd>Cmd</kbd>+<kbd>Enter</kbd> 分屏打开。
- 拖边缘改大小，拖标签栏挪位置，双击标签栏回居中，大小和位置都会记住。

### 光标旁 LSP 导航：Show Usages、Choose Implementation 与 Quick Definition

Zedi 默认开启 `"lsp_results_location": "popup"` 和 `"code_lens": "on"`，查引用、看定义和选实现都不用切走当前文件：

- **Show Usages**（<kbd>Alt</kbd>+<kbd>F7</kbd>、<kbd>Cmd</kbd>+<kbd>Alt</kbd>+<kbd>F7</kbd>、<kbd>Cmd</kbd>+点击定义，或点 `"N references"` Code Lens）直接弹在符号底下，标题带符号类型、文件名和引用数。单击在下方预览框看上下文，双击或 <kbd>Enter</kbd> 跳转（<kbd>Cmd</kbd>+<kbd>Enter</kbd> 分屏）。打字过滤、拖边改大小，<kbd>Esc</kbd> 关闭。
- **Choose Implementation / Declaration**（<kbd>Cmd</kbd>+<kbd>Alt</kbd>+<kbd>B</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>B</kbd>、`"N implementations"` Code Lens、边栏实现箭头，或者跳转定义 / 类型定义 / 声明命中多个目标时）会弹一个不带预览的紧凑列表，像 `Shape for Circle (in shapes.rs[18])` 这样干干净净，单击或 <kbd>Enter</kbd> 直接跳。
- **Quick Definition**（macOS 为 <kbd>Alt</kbd>+<kbd>Space</kbd>，Linux / Windows 为 <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>I</kbd>；`lsp_locations::QuickDefinition`）在光标下方弹窗就地预览符号定义，即使只有一个定义也不会把光标跳走。
- **更习惯 IDEA 的 Find 工具窗？** 把 `"lsp_results_location"` 改成 `"adjacent_pane"` 就行。结果全放右侧分屏，下次搜索直接复用不再堆标签；<kbd>Enter</kbd> 回到原分屏定位，<kbd>Esc</kbd> 关闭。

### Recent Locations

按 <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd>（Linux / Windows 为 <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd>；`recent_locations::Toggle`）列出最近浏览过的代码位置，每条带高亮代码行，下方带实时上下文预览。

- 弹窗打开时再按一次快捷键（或勾选 **Show changed only**），可一键切换成只看最近修改过的位置（相邻行的修改会自动合并）。
- 支持打字过滤，<kbd>Enter</kbd> 跳转，<kbd>Cmd</kbd>+<kbd>Enter</kbd> 分屏打开。

### Paste from History

按 <kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>V</kbd>（Linux / Windows 为 <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>V</kbd>；`clipboard_history::PasteFromHistory`）调出最近 50 条复制 / 剪切历史（也会自动收录从其他应用刚复制进系统剪贴板的内容），支持模糊过滤和下方完整预览，选中直接粘贴。

### Git 变更气泡与选区提交历史

- **Git 变更气泡**（默认开启 `"git": { "hunk_popup": true }`）：点一下侧边栏 Git 变更条，在下方浮出改动前的原文，带语法高亮和词级差异标记，不顶乱下面的代码。顶部工具栏可直接切上一个/下一个变更、一键回滚、展开行内 Diff 或复制原文。
- **选区提交历史**（`git::ShowHistoryForSelection`，编辑器右键菜单同样可用）：选中任意几行代码，直接在 Git Graph 里只看改动过这几行的提交记录（`git log -L`）。

### JetBrains 边栏与常用快捷键

- **JetBrains 边栏**（默认开启 `"gutter": { "jetbrains_layout": true }`）：点行号直接打断点（启用中的断点行带淡色底色）、Git 变更条贴近代码与断点错开、有实现的 trait / 接口行边栏直接显示可点击的 **Go to Implementations** 跳转箭头。
- **Run Anything**：双击 <kbd>Ctrl</kbd>（`task::Spawn`）随时唤起任务运行框。
- **书签**：macOS 用 <kbd>F3</kbd> / <kbd>Alt</kbd>+<kbd>F3</kbd> / <kbd>Cmd</kbd>+<kbd>F3</kbd>（Linux / Windows 用 <kbd>F11</kbd> / <kbd>Ctrl</kbd>+<kbd>F11</kbd> / <kbd>Shift</kbd>+<kbd>F11</kbd>）切换书签、添加带标签书签和查看书签列表。

### 与官方 Zed 独立共存

Zedi 使用独立的应用名（`Zedi`）、配置与数据目录（macOS 下为 `~/.config/zedi` 与 `~/Library/Application Support/Zedi`，Linux / Windows 下为对应的 `zedi` / `Zedi` 目录）、`zedi` 命令和 `zedi://` 协议；在 macOS 上也装成独立的 `/Applications/Zedi.app`（`dev.zedi.Zedi`），不碰你原来的 Zed。自动更新默认关闭（不然更新一下就把 Zedi 覆盖回原版 Zed 了），遥测也默认关闭。

## 下载

每周和上游 Zed 同步之后，会自动编译一版给 Apple 芯片 Mac 用的 Zedi，发布在 [Releases](https://github.com/mor9x/zedi/releases/latest)。下载 `Zedi-<版本>-<日期>-macos-aarch64.zip`，解压后把 `Zedi.app` 放进 `/Applications`。这个包没有经过苹果公证，第一次打开前先去掉隔离标记：

```bash
xattr -dr com.apple.quarantine /Applications/Zedi.app
```

Zedi 不会自动更新，想更新就重新下载新版本。

## 编译与安装

**macOS（打包安装 `Zedi.app`）：** 先按 [Building Zed for macOS](./docs/src/development/macos.md) 装好依赖，然后执行：

```bash
script/bundle-zedi
```

编译 Release、打好 `Zedi.app`，直接装进 `/Applications`。

- 只打包不安装：`script/bundle-zedi --no-install`（产物在 `target/release/bundle/osx/Zedi.app`）。
- 想要终端里的 `zedi` 命令：打开 Zedi，点顶部菜单栏 **Zedi → Install CLI**（软链到 `/usr/local/bin/zedi`）。
- 本地开发调试：`cargo run` 跑的是 dev 渠道调试版，可以和 `/Applications/Zedi.app` 同时开着。

**Linux 与 Windows（从源码编译）：** 先按 Zed 官方的 [Linux](./docs/src/development/linux.md) 或 [Windows](./docs/src/development/windows.md) 环境说明准备依赖，然后执行：

```bash
cargo build --release --bin zedi
```

## 默认配置与微调

上面这些开箱就已经全部打开了。想覆盖哪项，写进 `~/.config/zedi/settings.json` 即可：

```jsonc
{
  "base_keymap": "JetBrains",             // 内置双击 Shift、Quick Definition、Recent Locations、Paste from History 等
  "lsp_results_location": "popup",        // 可换 "adjacent_pane"、"picker" 或 "multi_buffer"
  "code_lens": "on",                      // 可改 "off" 或 "menu"
  "gutter": { "jetbrains_layout": true },
  "git": { "hunk_popup": true }
}
```

如果把 `base_keymap` 换成了其他键位，还想保留其中某些快捷键，可以在 `~/.config/zedi/keymap.json` 里单独绑定 `search_everywhere::Toggle`、`lsp_locations::QuickDefinition`、`recent_locations::Toggle`、`clipboard_history::PasteFromHistory` 等 action。

想沿用原版 Zed 的配置？把 `~/.config/zed/settings.json` 复制成 `~/.config/zedi/settings.json`，顺手删掉里面显式写过的 `"base_keymap": "Zed"` 或 `"lsp_results_location": "multi_buffer"` 就行。

## 跟进上游 Zed

改动刻意压得很小。[`zedi_release.yml`](.github/workflows/zedi_release.yml) 这个 workflow 每天会把上游 `zed/main` 合并进 `main`，效果和 GitHub 上的 **Sync fork** 按钮一样；每周还会发布一个新版本。

<details>
<summary>手动合并上游（比如需要解决冲突时）</summary>

```bash
git remote add zed https://github.com/zed-industries/zed.git
git fetch zed
git merge zed/main
```

</details>

## 协议

基于 Zed Industries 的 [Zed](https://github.com/zed-industries/zed)（`GPL-3.0-or-later`，部分标注组件为 `Apache-2.0`）。

Zedi 是独立维护的分支，与 Zed Industries、JetBrains 均无官方关联。JetBrains、IntelliJ IDEA、RustRover、WebStorm 为 JetBrains s.r.o. 注册商标。
