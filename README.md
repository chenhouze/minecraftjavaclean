# Minecraft Java 版清理与优化工具 (Tauri + JS)

用于安全清理 Minecraft Java 版目录中的冗余文件与运行痕迹，无损优化游戏本体 JAR，并支持画质性能一键调优。
**架构：Rust 后端（Tauri v2）+ 纯 JS 前端（`ui/`，无框架、无 npm 依赖）**，界面运行在系统 WebView2 中；
编译为独立单文件 `mc-cleaner.exe`（前端已内嵌），双击运行不弹命令行窗口；
删除默认通过 Windows 回收站进行，可随时还原；被清理的语言 / 音频资源对象和依赖库还会被记入「文件还原」页，可勾选后联网重新下载回原位置。

## 核心功能

1. **语言文件清理 (`assets/indexes` & `assets/objects` + 可选解压资源包)**
   - 默认保留 `zh_cn` 与 `en_us`，界面以复选框勾选保留语言（含 `zh_tw`、`zh_hk`、`ja_jp` 及扫描检测到的语言），也支持输入自定义语言代码添加。
   - **跨索引 Hash 保护**：自动检查 `assets/indexes/` 下所有版本的索引文件，若某物理对象文件被保留语言或其他资源共享引用，绝不会误删。

2. **音频文件清理 (`assets/indexes` & `assets/objects` + 可选解压资源包)**
   - 按类型细分：`背景音乐 (music)`、`唱片音乐 (records)`、`环境音效 (ambient)`、`其他音效 (sounds)`。
   - 仅清理音频文件（`.ogg/.wav/.mp3/.mus`），保留 `sounds.json` 事件索引。

3. **模组 `config/` 残留清理**
   - **非现存 `saves/` 存档残留**：识别 `config/` 中按单人存档组织的目录（如 `sp/`、`worlds`、`saves` 等及同级包含现存存档名的目录），清理已不存在于 `saves/` 的残留数据。
   - **没有任何存档时**：`saves/` 存在但一个存档都没有，`config/` 中按存档划分的数据全部视为无主残留并默认勾选。
   - **已卸载模组残留**：解析 `mods/` 下 JAR（含 Fabric `fabric.mod.json`、Quilt `quilt.mod.json`、Forge/NeoForge `mods.toml` / `neoforge.mods.toml`、旧版 `mcmod.info`、LiteLoader 及嵌套子 JAR `META-INF/jars/*.jar`），对照清理 `config/` 中无对应模组的孤立配置。
   - **风险内容识别（只列出，需手动删除）**：以下情况不会被自动勾选，必须由你逐项手动勾选后才会删除，且「全选 / 反选」不会触碰它们：
     - `saves/` 目录缺失时，config 中按存档划分的数据（无法确认归属）；
     - 内部含 `level.dat` / `region` / `entities` / `playerdata` / `*.mca` 等存档特征的目录（可能是被移动或备份的存档）；
     - 与现存存档名称高度相似（仅大小写或分隔符不同）的条目；
     - 名称与已安装模组相关但未达到精确匹配的条目（删除会让模组恢复默认配置）；
     - 名称含 `save` / `world` / `level` 等关键字但不在已知存档容器内的条目；
     - 体积 ≥ 20 MB 且归属不明的目录；
     - `mods/` 目录缺失时的全部顶层配置条目。
   - 内置加载器白名单（`fml.toml`、`forge-*`、`neoforge-*` 等），并支持界面一键加入/管理持久化白名单（`mc_cleaner_whitelist.json`）。

4. **游戏使用痕迹清理（新增）**
   - 常规痕迹与无用文件夹（默认勾选）：`logs/` 运行日志、`crash-reports/` 崩溃报告、`debug/` 调试目录、`data/` 数据缓存目录、`lang.json` 语言缓存、`.mixin.out/` Mixin 缓存、`.fabric/` Fabric 加载器缓存、`downloads/` 下载缓存、存档备份文件夹（`backups/`、`backup/`、`simplebackups/`、`ftbbackups/` 等，支持 `saves/` 内非真实存档的 `backups/` 子目录）、`hs_err_pid*.log` / `replay_pid*.log` JVM 崩溃转储。
     - `debug/`、`data/`、`lang.json` 为独立开关（界面「使用痕迹」页的「调试目录」「数据缓存目录」「语言缓存」），默认勾选；若某些模组依赖其中的数据，取消勾选即可保留。
   - 敏感痕迹（默认关闭，需手动开启）：账号与联机缓存（`usercache.json`、`usernamecache.json`、`realms_persistence.json` 等，删除后需重新登录）、Windows「最近使用的项目」快捷方式、Prefetch 预读取（通常需管理员权限）。
   - **安全边界**：绝不触碰 `saves/` 中的真实存档（存在 `level.dat` 等存档特征时受保护）、`mods/`、`config/`、`assets/`、`versions/` 等核心用户数据；版本隔离模式下 `.minecraft` 全局根目录的存档备份默认不勾选，需人工确认。

5. **游戏本体 JAR 优化（新增）**
   - 自动定位 `versions/<版本>/<版本>.jar`。
   - 优化项：移除签名文件（`META-INF/*.SF|*.DSA|*.RSA|*.EC`、`SIG-*`）、去除重复条目、最高压缩（Deflate 9）、已压缩媒体（png/ogg/jpg/zip 等）改用 Stored 避免二次压缩、保留原始修改时间并保证 `META-INF/MANIFEST.MF` 排在最前。
   - **安全流程**：写入临时文件 → 完整校验（条目数一致且逐条可读）→ 备份原文件为 `.bak` → 替换；任何一步失败原 JAR 均不受影响。若重压缩后体积未变小，则保留原文件。
   - 界面提供「分析」（条目数 / 签名 / 重复 / 估算可省空间）与「优化」两种操作，可单选或批量。

6. **游戏主界面定制（新增）**
   - 直接修改游戏本体 JAR 内的标题画面资源，自动识别并分类：主 Logo / 标识（`textures/gui/title/minecraft.png`、`mojangstudios.png`）、副标题（`edition.png`）、全景背景（`background/panorama_*.png`）、菜单背景（`textures/gui/options_background.png`）、按钮与控件贴图（`textures/gui/widgets.png`、`textures/gui/widgets/*.png`）、游戏图标（`icon.png`、`icons/*`、`pack.png`）、字体贴图（`textures/font/*.png`）等。
   - **替换图片**：选择本地 PNG 覆盖对应条目（会提示图片尺寸，非标准 PNG 会给出警告）。
   - **随机标语**：多行编辑 `texts/splashes.txt`（标题下方黄字，每行一条）。
   - **语言文字（含按钮名称）**：解析 `zh_cn` / `zh_tw` / `zh_hk` / `en_us` / `en_gb` / `ja_jp` 中的**全部文字键**，可按语言切换、关键词搜索，并可用「只看主界面常用键」筛选出单人游戏 / 多人游戏 / 选项 / 退出等按钮键（内置常用键中文说明）；只改已存在的键，不会凭空注入新键。
   - **制作人员名单**：编辑 `texts/credits.json` / `credits.txt` 全文。
   - **资源包描述**：只改 `pack.mcmeta` 的 `pack.description`，`pack_format` 等字段保持原样。
   - **还原**：首次修改某条目时会把原始字节另存到 `<jar 同目录>/.mc-cleaner-originals/`，可单条目还原；也可一键从 `.bak` 备份还原整个 JAR。
   - **安全流程**：写临时文件 → 完整校验（条目数一致、全部可读、被替换条目内容逐字节比对）→ 备份 → 替换。修改前请先关闭正在运行的游戏。

7. **版本隔离支持**
   - 自动识别标准 `.minecraft` 目录、`.minecraft/versions/<版本>/` 版本隔离目录以及 Prism Launcher / MultiMC 实例结构。

8. **打包单文件 MC（`src/packer.rs` + `src/packed_launcher.rs`）**
   - 把整个游戏目录打包成**单个 exe**：复制本程序作为启动器，在末尾追加「内嵌 ZIP 归档 + 清单 JSON + 尾部标记（魔数 `MCPACK01` + 归档长度 + 清单长度）」。PE 会忽略尾部附加数据，产物仍是普通 exe，双击即进游戏。
   - **内嵌内容 = 整个 `.minecraft` 原样镜像**：`assets/`、`libraries/`、`versions/`（含所有版本）、`java25/`，以及 `mods/`、`config/`、`saves/`、`resourcepacks/`、`shaderpacks/`、`options.txt` 等全部内容，一律按源目录里的相对路径收进归档；空文件夹也一并写入，解压后目录树与源文件夹完全相同。
     - **不改游戏文件**：不重排、不改名、不删内容、不做「版本隔离」式搬运——`java25` 放在哪就还放在哪（例如 `versions/1.20.1/java25/`）。
     - **版本隔离也会照原样还原**：判定不只看「选的目录是不是隔离目录」——只要 `versions/<默认版本>/` 里有 `mods`、`config`、`saves`、`resourcepacks`、`shaderpacks`、`options.txt` 之类的实例数据，同样认定为隔离实例（`logs`、`crash-reports` 这类痕迹不作为依据）。清单里记下 `isolated`，运行时 `--gameDir` 指向 `versions/<版本>`，mods / config / 存档都从那里读，行为与原来一致。
     - 只有下一次启动会自动重建的运行痕迹不入包：`logs/`、`crash-reports/`、`debug/`、`data/`、`downloads/`、`natives/`、`.mixin.out/`（`.minecraft` 根目录和 `versions/<版本>/` 下同名目录）。
   - **首次运行检查**：启动器看 exe 同级目标文件夹（沿用原游戏目录名，例如 `.minecraft`）里有没有 `versions/<默认版本>/<版本>.json`，没有才解压。整个过程**不往游戏目录里写任何标记文件**，也不改已有文件。
   - **玩家名 = exe 文件名**（去掉 `.exe`）：想改玩家名，直接改 exe 的文件名即可。名字不符合 `[A-Za-z0-9_]{3,16}` 时会自动规范化，并在终端日志里提示实际使用的名字。
   - **多版本 / 多实例**：`versions/` 下的版本会全部一起打包；打包时勾选的版本用于校验并确定默认启动版本。
     - 包里只有**一个**实例时，双击直接启动，不打扰。
     - 包里**多于一个**实例时，终端窗口先弹出选择框（`↑↓` 选择、回车确认，也可以直接用鼠标点），选完才启动；命令行 `打包后的exe.exe --version <版本名>` 可跳过选择。
     - 每个实例是否版本隔离，按它自己的 `versions/<版本>/` 里有没有 `mods`、`config`、`saves` 等数据单独判断。
   - **启动界面是终端**（`src/term_ui.rs`，双击 exe 会自动开一个控制台窗口）：
     ```text
     版本：1.20.1
     java：17.0.1
     玩家名：Steve
     启动进度：42%
     启动步骤：解压游戏文件（3/6）
     ------------------------------------------------------------（铺满整行）
     （游戏日志向下滚动）
     ```
     - 游戏进程的 stdout/stderr 实时显示在日志区；终端窗口大小变化会重新排版。
     - 游戏窗口出现后终端不会自动关闭，继续显示日志；游戏退出后按回车或 `Ctrl+C` 关闭终端（运行中按 `Ctrl+C` 会终止游戏进程并退出）。
   - 启动**完全不经过任何启动器**：启动器的「游戏文件校验 / 自动修复 / 重新下载」都不会触发，被本工具优化或定制过的游戏本体 JAR 原样加载。
   - 账号固定为离线模式（`--accessToken 0 --userType legacy`，UUID 按 `OfflinePlayer:<名字>` 推导），无法加入需要正版验证的服务器。
   - Java 使用内嵌的 `java25/`，classpath 通过 `CLASSPATH` 环境变量传递（规避命令行长度上限），natives 解压到 `%TEMP%\mcpack-natives-<pid>` 并在游戏结束后清理。
   - 「打包单文件 MC」页先「解析」查看将内嵌的版本 / 体积 / 解压目录 / 警告，再选输出路径打包，打包过程有实时进度条。版本无法离线启动（缺库、缺 assets、模块化启动、Java 版本不符）时会拒绝打包并说明原因。

9. **依赖库无用文件清理（新增）**
   - 遍历所有已安装版本的 JSON（含 `inheritsFrom` 继承链），收集其引用的依赖库文件；`libraries/` 下未被任何版本引用的文件即为无用。
   - 引用来源：`downloads.artifact.path`、`downloads.classifiers.*.path`、Maven 坐标 `group:artifact:version[:classifier][@ext]`、`natives` 分类器（含 `${arch}` → 64/32）——优先取 `downloads` 里的真实路径，缺失时再由坐标推导，两者并集，宁可多保留。
   - 整目录都未被引用时合并为一个目录条目；被引用目录里的残留（`.part` / `.lastUpdated` 等下载残留）单独列出。
   - **保护前缀白名单（界面可改）**：启动器在运行时通过 `-javaagent` 等注入的库（如 PCL2 的 `org/glavo/lwjgl-unsafe-agent/`）不会出现在版本 JSON 里，删掉会导致启动失败，按前缀整体保护、绝不列出。默认值来自源码常量 `DEFAULT_PROTECTED_PREFIXES`；「依赖库」页的「修改保护前缀…」按钮可增删前缀、「恢复默认」，保存后写入 EXE 同目录的 `libraries_protect.txt`（纯文本，一行一个，`#` 开头为注释），下次扫描即生效。
   - **安全边界**：找不到任何版本 JSON、或所有版本都提取不到依赖引用时完全不列出条目；存在无法读取 / 解析的版本 JSON、或继承链断裂（父版本 JSON 缺失）时全部默认不勾选并告警；`.pom` / `.sha1` / `.json` 等附属文件默认不勾选；只扫描 `libraries/`，不触碰 `versions/`、`mods/`、`saves/`、`assets/`。

10. **游戏优化（新增，`src/game_optimizer.rs`）**
   - **画质性能调优（options.txt）**：**10 档预设**（1 极简 / 2 很低 / 3 低 / 4 中低 / 5 均衡 / 6 中高 / 7 高 / 8 很高 / 9 极致 / 10 极限），渲染距离从 2 一路到 32，一键调整渲染距离、模拟距离、实体距离倍率、粒子、Mipmap、生物群系过渡、实体阴影、平滑光照、环境光遮蔽、图像品质、云（`clouds` / `cloudStatus` / `renderClouds` 新旧写法都认）、视角摇晃（`bobView` / `viewBobbing`）、帧率上限、垂直同步、失去焦点暂停、屏幕特效强度、菜单背景模糊、各向异性过滤、旧版顶点缓冲 / 帧缓冲等；应用前逐键预览「旧值 → 新值」并标出改动条数，页面上同时列出本次可调优的键。档位越高帧率上限越宽（60 → 0 不限制），9/10 档关闭垂直同步、后台不再暂停。
   - **只改已存在的键**：绝不新增键，自动兼容旧版 `true/false` 与新版数值/字符串写法（如 `smoothLighting`、`clouds`）；`fov`、按键绑定等无关设置原样保留。
   - **自动备份可还原**：写入前备份为 `options.txt.mc-cleaner.bak`（已存在则加时间戳），界面一键还原最近备份。
   - **自定义设置**：游戏优化页新增「自定义设置」表格，逐项列出可调键的当前值，填写新值即改（留空不改）；可先选一档预设「填入」再微调，另有「清空」与「应用自定义（自动备份）」。与预设一样只改已存在的键，且拒绝含冒号 / 换行的值以免破坏文件格式。
   - **日志与崩溃报告清理**：独立扫描 `logs/`、`crash-reports/`、`.mixin.out/`、JVM 崩溃转储，复用统一删除管线（回收站/永久删除），与主扫描互不干扰。

11. **文件还原：联网重新下载（新增，`src/restore_download.rs`）**
   - **记录可还原的文件**：每次清理（回收站或永久删除都算）完成后，本次确实被删除、且能从 Mojang 官方源重新下载的文件会记入 EXE 同目录的 `mc_cleaner_restore.json`：
     - `assets/objects/<前2位>/<hash>` 语言 / 音频资源对象 → `https://resources.download.minecraft.net/<前2位>/<hash>`；
     - `libraries/` 下未被引用的依赖库文件（含整目录条目，删除前展开成逐个文件）→ `https://libraries.minecraft.net/<Maven 相对路径>`。`.part` / `.lastUpdated` 等下载残留官方源没有，不记录；资源包内文件、日志、Config、调试目录、Java 文件等本地文件不记录（请到 Windows 回收站还原）。
   - **「文件还原」页**：列出全部记录（清理时间、类型、类别、原路径、大小、下载源、状态），每条带复选框，可单条勾选、全选或「全选可还原」，点「下载并还原所选」逐个联网下载；进度条实时显示当前文件与结果。
   - **优先官方源，失败再用镜像源**：每条记录按顺序尝试下载，前一个源失败（网络错误、HTTP 错误或 SHA-1 校验不通过）才换下一个，全部失败才报告失败（错误信息会分别列出官方源与镜像源的失败原因）：
     1. 官方源：`https://resources.download.minecraft.net/...` / `https://libraries.minecraft.net/...`；
     2. BMCLAPI 镜像源：`https://bmclapi2.bangbang93.com/assets/...` / `https://bmclapi2.bangbang93.com/maven/...`。
     依赖库的 `.sha1` 校验文件同样先读官方源、取不到再读镜像源。进度提示会标明来源（「来源：官方源」/「来源：BMCLAPI 镜像」），还原结果会统计其中有多少项来自镜像源。
   - **校验后落盘**：先下载到同目录临时文件，资源对象校验内容 SHA-1（必须等于文件名里的 hash），依赖库尝试读取 `.sha1` 文件校验（官方与镜像都没有提供时跳过校验）；校验失败不写入游戏目录并尝试下一个源。父目录不存在会自动重建。
   - **语言文件同步写回索引**：清理语言文件时若同步移除了 `assets/indexes/*.json` 中的对应条目，这些条目会随记录一起保存；还原该语言文件时自动把索引条目（hash / size）写回原索引文件，游戏可直接重新读取该语言。索引写入失败会告警且保留待写回状态，再点一次还原即可补写。
   - **原位置已存在文件**：不重复下载并视为已就绪；若该语言文件还有待写回的索引条目，仍可勾选还原（状态显示「文件已存在，待写回索引」）。已还原条目显示「已还原」不可再选；「清除已还原记录」只清理这些已完成记录。
   - 下载使用 Windows 10/11 自带的 `curl.exe`（无额外依赖，不弹黑窗口）；记录文件写入失败会在清理结果里给出警告，不影响本次清理本身。
   - 还原后重新扫描即可刷新各清理页的待清理列表。

## 使用方法

直接双击运行 `mc-cleaner.exe`（或 `cargo run --release`）。需要系统已安装 WebView2 运行时（Win10/11 一般自带）。

界面布局：左侧导航（语言文件 / 音频文件 / 模组 Config / 使用痕迹 / 依赖库 / Java 清理 / JAR 优化 / 主界面定制 / 打包单文件 MC / 游戏优化 / 文件还原 / 警告与日志），
每个清理类别是独立页面（各自扫描选项 + 整表滚动的条目表，表头复选框全选/全不选本页），
顶部选择游戏目录与版本并「开始扫描」，中部为统计卡片（已选 / 全部 / 各类别大小），
**底部为统一删除栏**（左→右）：已选统计、清理空目录、**实时进度条**、**导出清单**、删除方式（回收站 / 永久删除），最右侧是「删除」按钮。
界面固定为浅色主题；所有提示以窗口底部的 snackbar 轻提示呈现，5 秒后自动消失，也可手动关闭。
「查看识别到的存档与模组」和「管理白名单」以页内面板展开，不再弹出独立窗口；白名单持久化到 EXE 同目录 `mc_cleaner_whitelist.json`。
点击「删除」后立即执行，不再弹出二次确认窗口，请务必先确认勾选内容。
需要找回被清理的语言 / 音频资源对象或依赖库时，到「文件还原」页勾选条目并点「下载并还原所选」重新联网下载；本地文件（日志、Config 等）请从 Windows 回收站还原。
日志与崩溃报告的清理在「使用痕迹」页勾选对应项后重新扫描；「游戏优化」页负责 options.txt 画质性能预设。

前端源码在 `ui/`（index.html / style.css / app.js），通过 Tauri `invoke` 调用 `src/commands.rs` 暴露的命令；
修改前端后重新 `cargo build` 即可（前端在编译期内嵌进 EXE）。

## 编译与测试

推荐使用一键构建脚本（自动运行测试、编译发布版并复制到项目根目录）：

```powershell
.\build-exe.ps1
```

常用可选方式：

```powershell
# 跳过测试，快速重新打包
.\build-exe.ps1 -SkipTests

# 自定义输出位置
.\build-exe.ps1 -OutputPath "D:\Tools\mc-cleaner.exe"
```

也可以手动执行：

```powershell
cargo test --locked
cargo build --release --locked
```

生成的可执行文件位于 `target\release\mc-cleaner.exe`，一键脚本会将其复制为项目根目录的 `mc-cleaner.exe`。
打包流程最后一步会调用 `strip-icon.ps1` 剥离 EXE 内的图标资源（Tauri 在 Windows 上编译时强制嵌入图标），
因此程序在资源管理器、任务栏与窗口标题栏均显示 **Windows 默认图标**，项目内不含任何图标文件；
`build.rs` 仅在构建期向 `target/` 写入一个 1×1 全透明占位图标以满足编译要求。
若旧 EXE 正在运行并被 Windows 锁定，脚本会自动改生成 `mc-cleaner-new.exe`，不会覆盖正在使用的程序。
发布版使用 `windows_subsystem = "windows"`，双击即可启动图形界面，不会出现控制台终端窗口；界面启动失败时改用系统弹窗提示错误。

## 后端安全与性能改进

- 资产索引仅缓存待清理候选，降低扫描内存占用；严格校验 SHA-1 Hash，阻止异常路径越界。
- 保留跨索引共享 Hash 保护；模组元数据与嵌套 JAR 设置读取上限，避免异常文件造成内存暴涨。
- 删除前合并重复路径和嵌套选中项，不重复统计空间；缺失路径会明确报告，不再误报成功。
- JAR 去重保留同名条目的最后一份，MANIFEST 顺序与完整可读性校验保持有效。
