/* Minecraft 清理与优化 — JS 前端（Tauri v2，withGlobalTauri）
   原版布局：左侧导航（每类清理独立页面）+ 顶部目录/版本 + 统计卡片 + 内容表
   + 底部统一删除栏（删除方式 / 进度 / 执行清理，点击后立即执行，无二次确认）
   提示统一使用窗口底部 snackbar，5 秒后自动消失，也可手动关闭。 */
"use strict";

const inv = window.__TAURI__.core.invoke;
const $ = (id) => document.getElementById(id);
// 可选绑定：元素不存在时静默跳过，避免一个缺失的控件让整个脚本初始化中断。
const on = (id, fn) => { const el = $(id); if (el) el.onclick = fn; };

const CAT_LABEL = {
  Language: "语言文件", Audio: "音频文件", ConfigSave: "Config 存档残留",
  ConfigMod: "Config 模组残留", ConfigRisk: "Config 风险", Trace: "使用痕迹",
  Library: "依赖库", Java: "Java 无用内容",
};
const CAT_ORDER = ["Language", "Audio", "ConfigSave", "ConfigMod", "ConfigRisk", "Trace", "Library", "Java"];
const PAGE_CATS = {
  language: ["Language"],
  audio: ["Audio"],
  config: ["ConfigSave", "ConfigMod", "ConfigRisk"],
  trace: ["Trace"],
  library: ["Library"],
  java: ["Java"],
};
const CLEAN_PAGES = Object.keys(PAGE_CATS);
const KIND_LABEL = {
  Logo: "Logo", Edition: "版本副标题", Panorama: "全景图", Background: "背景",
  Widget: "按钮/控件贴图", Icon: "图标", Font: "字体", Splash: "闪烁标语",
  Credits: "终末之诗/名单", Lang: "语言文件", PackMeta: "资源包描述", Other: "其他",
};
const TEXT_KINDS = new Set(["Splash", "Credits", "Lang", "PackMeta"]);
const LANG_PAGE_SIZE = 60;

const S = {
  scan: null,            // {result, stats}
  current: "language",
  whitelist: [],
  menuJar: "", menu: null,
  langIdx: 0, langPage: 0, langEdits: {},
  keyLabelCache: {},
  editingEntry: null,
  busy: false,
  libPrefixes: [],       // 依赖库保护前缀（当前生效值）
  libPrefixDraft: [],    // 面板内编辑中的副本
  javaManualPaths: [],   // 手动添加的 Java 路径
  javaDiscovery: null,   // 最近一次游戏目录 Java 搜索结果
  restore: [],           // 可联网下载还原的历史记录（文件还原页）
  restoreSel: new Set(), // 已勾选待下载还原的记录 id
};

// ---------------------------------------------------------------- 工具

function fmtSize(n) {
  if (n < 1024) return n + " B";
  const units = ["KB", "MB", "GB", "TB"];
  let v = n;
  for (const u of units) { v /= 1024; if (v < 1024 || u === "TB") return v.toFixed(2) + " " + u; }
  return n + " B";
}
function esc(s) {
  return String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
}

/* 底部 snackbar：5 秒自动消失，可手动关闭 */
let snackTimer = null;
function snack(kind, msg) {
  const bar = $("snackbar");
  $("snackbarText").textContent = msg;
  bar.className = "snackbar " + kind;
  clearTimeout(snackTimer);
  snackTimer = setTimeout(() => bar.classList.add("hidden"), 5000);
}
$("snackbarClose").onclick = () => { clearTimeout(snackTimer); $("snackbar").classList.add("hidden"); };

function oplog(kind, msg) {
  const div = document.createElement("div");
  div.className = kind;
  div.textContent = `[${new Date().toLocaleTimeString()}] ${msg}`;
  $("opLog").prepend(div);
}
async function call(cmd, args) {
  try {
    return await inv(cmd, args);
  } catch (e) {
    const msg = typeof e === "string" ? e : (e.message || JSON.stringify(e));
    snack("err", msg);
    oplog("err", `${cmd} 失败：${msg}`);
    throw e;
  }
}
async function withBusy(fn) {
  if (S.busy) { snack("warn", "上一个操作还在进行中…"); return; }
  S.busy = true;
  try { await fn(); } catch (_) { /* call 已提示 */ } finally { S.busy = false; }
}
function kvHtml(pairs) {
  return pairs.map(([k, v]) => `<div class="k">${esc(k)}</div><div>${esc(v)}</div>`).join("");
}

// ---------------------------------------------------------------- 顶栏 / 导航

function showPage(page) {
  S.current = page;
  document.querySelectorAll(".nav-item").forEach((x) => x.classList.toggle("active", x.dataset.page === page));
  document.querySelectorAll(".page").forEach((p) => p.classList.toggle("active", p.id === "page-" + page));
  const isClean = CLEAN_PAGES.includes(page);
  $("cleanBar").classList.toggle("hidden", !isClean);
  $("statsCards").classList.toggle("hidden", !isClean);
  if (isClean) renderPage(page);
  if (page === "java" && !S.javaDiscovery) refreshJavaDiscovery();
  if (page === "jar" || page === "menu") refreshJarLists();
  if (page === "pack") refreshPackVersions();
  if (page === "restore") refreshRestore();
}
document.querySelectorAll(".nav-item").forEach((b) => { b.onclick = () => showPage(b.dataset.page); });

async function refreshVersions() {
  const dir = $("dirInput").value.trim();
  if (!dir) return;
  const versions = await call("list_versions", { dir });
  const sel = $("versionSelect");
  const cur = sel.value;
  sel.innerHTML = '<option value="">全局目录</option>' +
    versions.map((v) => `<option value="${esc(v)}">${esc(v)}</option>`).join("");
  if (versions.includes(cur)) sel.value = cur;
  if (S.current === "pack") await refreshPackVersions();
}
$("btnBrowse").onclick = () => withBusy(async () => {
  const p = await call("pick_folder");
  if (p) { $("dirInput").value = p; await refreshVersions(); await refreshJavaDiscovery(); }
});
$("dirInput").addEventListener("change", () => withBusy(async () => {
  await refreshVersions();
  await refreshJavaDiscovery();
}));
$("versionSelect").addEventListener("change", () => withBusy(refreshJavaDiscovery));

// ---------------------------------------------------------------- 保留语言（勾选式）

const DEFAULT_KEEP = ["zh_cn", "en_us"];
const QUICK_KEEP = ["zh_cn", "zh_tw", "zh_hk", "ja_jp", "en_us"];
S.keepLangs = new Set(DEFAULT_KEEP);
S.detectedLangs = [];

function renderKeepLangs() {
  const codes = [...new Set([...QUICK_KEEP, ...S.detectedLangs, ...S.keepLangs])];
  $("keepLangBoxes").innerHTML = codes.map((c) => `
    <label class="lang-box"><input type="checkbox" data-lang="${esc(c)}" ${S.keepLangs.has(c) ? "checked" : ""}> ${esc(c)}</label>`).join("");
  $("keepLangBoxes").querySelectorAll("input[type=checkbox]").forEach((cb) => {
    cb.onchange = () => {
      if (cb.checked) S.keepLangs.add(cb.dataset.lang);
      else S.keepLangs.delete(cb.dataset.lang);
    };
  });
}
$("btnKeepLangAdd").onclick = () => {
  const v = $("keepLangCustom").value.trim().toLowerCase();
  if (!v) return;
  S.keepLangs.add(v);
  $("keepLangCustom").value = "";
  renderKeepLangs();
};
$("keepLangCustom").addEventListener("keydown", (e) => { if (e.key === "Enter") $("btnKeepLangAdd").onclick(); });

// ---------------------------------------------------------------- 扫描

function buildScanRequest() {
  return {
    dir: $("dirInput").value.trim(),
    version: $("versionSelect").value || null,
    customAssetsDir: null,
    languages: $("selLang").checked,
    audio: $("selAudio").checked,
    configs: $("selConfig").checked,
    traces: $("selTrace").checked,
    libraries: $("selLib").checked,
    java: $("selJava").checked,
    keepLanguages: [...S.keepLangs],
    includeResourcepackLangs: $("rpLangs").checked,
    audioSubcategories: [...document.querySelectorAll(".audioSub:checked")].map((c) => c.value),
    includeResourcepackAudio: $("rpAudio").checked,
    scanConfigOrphanedSaves: $("cfgSaves").checked,
    scanConfigOrphanedMods: $("cfgMods").checked,
    scanConfigRisk: $("cfgRisk").checked,
    treatDisabledModsAsInstalled: $("cfgDisabled").checked,
    configWhitelist: S.whitelist,
    traceLogs: $("trLogs").checked,
    traceCrashReports: $("trCrash").checked,
    traceMixinOut: $("trMixin").checked,
    traceFabricCache: $("trFabric").checked,
    traceDownloads: $("trDownloads").checked,
    traceDebugDir: $("trDebug").checked,
    traceDataDir: $("trData").checked,
    traceLangJson: $("trLangJson").checked,
    traceSaveBackups: $("trBackups").checked,
    traceErrorDumps: $("trDumps").checked,
    traceAccountFiles: $("trAccount").checked,
    traceWindowsRecent: $("trRecent").checked,
    tracePrefetch: $("trPrefetch").checked,
    libraryProtectPrefixes: [...S.libPrefixes],
    javaManualPaths: [...S.javaManualPaths],
    javaCleanSymbols: $("javaSymbols").checked,
    javaCleanSources: $("javaSources").checked,
    javaCleanDocs: $("javaDocs").checked,
    javaCleanJdkDev: $("javaJdkDev").checked,
    javaCleanLegal: $("javaLegal").checked,
    javaCleanDevBin: $("javaDevBin").checked,
  };
}

// ---------------------------------------------------------------- 扫描进度（底部弹窗）

let unlistenScan = null;

async function ensureScanListener() {
  if (unlistenScan || !window.__TAURI__?.event) return;
  unlistenScan = await window.__TAURI__.event.listen("scan-progress", (ev) => {
    const p = ev.payload || {};
    const total = p.total || 1;
    // 阶段进行中算半格，完成算一格，这样进度条在阶段内也会前进
    const done = Math.max(0, (p.step || 1) - 1 + (p.done ? 1 : 0.5));
    const pct = Math.min(100, Math.round((done / total) * 100));
    $("scanTitle").textContent = "正在扫描…";
    $("scanStage").textContent = `阶段 ${p.step || 1}/${total} · ${p.stage || ""}${p.done ? "（完成）" : ""}`;
    $("scanBar").style.width = pct + "%";
    $("scanPercent").textContent = pct + "%";
    $("scanFound").textContent = `已发现 ${p.found || 0} 项`;
  });
}

function showScanBox(show) {
  $("scanBox").classList.toggle("hidden", !show);
  if (show) {
    $("scanTitle").textContent = "正在扫描…";
    $("scanStage").textContent = "准备中";
    $("scanBar").style.width = "0%";
    $("scanPercent").textContent = "0%";
    $("scanFound").textContent = "";
  }
}

$("btnScan").onclick = () => withBusy(async () => {
  const req = buildScanRequest();
  if (!req.dir) { snack("warn", "请先选择游戏目录。"); return; }
  await ensureScanListener();
  showScanBox(true);
  const t0 = performance.now();
  try {
    const view = await call("scan", { req });
    S.scan = view;
    S.detectedLangs = view.result.detected_languages || [];
    renderKeepLangs();
    $("detectedLangs").textContent = S.detectedLangs.length
      ? `已检测到语言：${S.detectedLangs.join("、")}`
      : "未检测到语言索引（assets/indexes 为空或目录不含 assets）。";
    renderStats(); renderContext(); renderWarnings(view.result.warnings);
    CLEAN_PAGES.forEach(renderPage);
    await refreshJavaDiscovery();
    const ms = Math.round(performance.now() - t0);
    oplog("ok", `扫描完成：${view.stats.totalCount} 项 / ${fmtSize(view.stats.totalSize)}（${ms} ms）`);
    snack("ok", `扫描完成，共 ${view.stats.totalCount} 项可清理内容。`);
  } finally {
    $("scanBar").style.width = "100%";
    $("scanPercent").textContent = "100%";
    $("scanTitle").textContent = "扫描完成";
    setTimeout(() => showScanBox(false), 600);
  }
});

function renderStats() {
  const st = S.scan?.stats;
  const box = $("statsCards");
  if (!st) { box.innerHTML = ""; return; }
  let html = `<div class="stat-card hl"><div class="num">${fmtSize(st.checkedSize)}</div><div class="lbl">已选 ${st.totalChecked} 项</div></div>
    <div class="stat-card"><div class="num">${fmtSize(st.totalSize)}</div><div class="lbl">全部 ${st.totalCount} 项</div></div>`;
  for (const c of CAT_ORDER) {
    const s = st.byCategory[c];
    if (!s) continue;
    html += `<div class="stat-card"><div class="num">${fmtSize(s.size)}</div><div class="lbl">${CAT_LABEL[c]} · ${s.count}</div></div>`;
  }
  box.innerHTML = html;
  $("deleteSummary").textContent = `已选 ${st.totalChecked} 项 / ${fmtSize(st.checkedSize)}`;
}

function renderContext() {
  const r = S.scan?.result;
  const saves = r?.detected_saves || [];
  const mods = r?.detected_mods || [];
  $("ctxSaves").innerHTML = saves.length
    ? saves.map((s) => `<span class="chip">${esc(s)}</span>`).join("")
    : '<span class="muted">（无）</span>';
  $("ctxMods").innerHTML = mods.length
    ? mods.map((m) => `<span class="chip">${esc(m.display_name || m.mod_id)}${m.disabled ? " [已禁用]" : ""}</span>`).join("")
    : '<span class="muted">（无）</span>';
}
$("btnToggleContext").onclick = () => $("contextPanel").classList.toggle("hidden");
$("btnToggleWhitelist").onclick = () => $("whitelistPanel").classList.toggle("hidden");

// ---------------------------------------------------------------- 每页条目表（整表滚动，无分页）

function pageItems(pageId) {
  if (!S.scan) return [];
  const cats = PAGE_CATS[pageId];
  const out = [];
  S.scan.result.items.forEach((it, idx) => {
    if (cats.includes(it.category)) out.push({ it, idx });
  });
  return out;
}

function renderPage(pageId) {
  const sec = $("page-" + pageId);
  if (!sec) return;
  const rows = pageItems(pageId);
  const showCat = pageId === "config";
  const cols = showCat ? 6 : 5;
  const body = sec.querySelector(".itemsBody");
  const selAll = sec.querySelector(".selAll");
  if (selAll) {
    selAll.checked = rows.length > 0 && rows.every(({ it }) => it.checked);
    selAll.disabled = rows.length === 0;
  }
  if (!rows.length) {
    body.innerHTML = `<tr><td colspan="${cols}" class="empty">${S.scan ? "本页没有可清理的条目。" : "尚未扫描。选择目录后点击「开始扫描」。"}</td></tr>`;
    return;
  }
  body.innerHTML = rows.map(({ it, idx }) => `
    <tr class="${it.category === "ConfigRisk" ? "risk-row" : ""}">
      <td><input type="checkbox" data-idx="${idx}" ${it.checked ? "checked" : ""}></td>
      ${showCat ? `<td>${CAT_LABEL[it.category] || it.category}</td>` : ""}
      <td>${esc(it.sub_category)}</td>
      <td class="path" title="${esc(it.path)}">${esc(it.relative_label || it.path)}</td>
      <td class="size">${fmtSize(it.size)}${it.is_dir ? ` <span class="muted">(${it.file_count} 文件)</span>` : ""}</td>
      <td class="reason">${esc(it.reason)}</td>
    </tr>`).join("");
  body.querySelectorAll("input[type=checkbox]").forEach((cb) => {
    cb.onchange = async () => {
      const idx = Number(cb.dataset.idx);
      try {
        const stats = await call("set_checked", { scope: "main", indices: [idx], checked: cb.checked });
        S.scan.stats = stats;
        S.scan.result.items[idx].checked = cb.checked;
        renderStats();
        const sAll = sec.querySelector(".selAll");
        if (sAll) sAll.checked = rows.every(({ it }) => it.checked);
      } catch (_) { cb.checked = !cb.checked; }
    };
  });
}

CLEAN_PAGES.forEach((pageId) => {
  const sec = $("page-" + pageId);
  const selAll = sec.querySelector(".selAll");
  if (!selAll) return;
  selAll.onchange = () => withBusy(async () => {
    if (!S.scan) return;
    const cats = PAGE_CATS[pageId];
    const stats = await call("check_all", { scope: "main", categories: cats, checked: selAll.checked });
    S.scan.stats = stats;
    S.scan.result.items.forEach((it) => {
      if (!cats.includes(it.category)) return;
      if (selAll.checked && it.category === "ConfigRisk") return; // 风险内容不随全选
      it.checked = selAll.checked;
    });
    renderStats(); renderPage(pageId);
  });
});

// ---------------------------------------------------------------- 底部统一删除栏

/* 删除进度：后端通过 delete-progress 事件实时回传 */
let unlistenProgress = null;
async function ensureProgressListener() {
  if (unlistenProgress || !window.__TAURI__?.event) return;
  unlistenProgress = await window.__TAURI__.event.listen("delete-progress", (ev) => {
    const p = ev.payload || {};
    const pct = p.total ? Math.round((p.processed / p.total) * 100) : 0;
    $("deleteProgressBar").style.width = pct + "%";
    $("deleteProgress").textContent = `${p.processed}/${p.total}（${pct}%）${p.label ? " · " + p.label : ""}`;
  });
}
function showProgress(show) {
  $("deleteProgressWrap").classList.toggle("hidden", !show);
  if (show) { $("deleteProgressBar").style.width = "0%"; $("deleteProgress").textContent = "准备中…"; }
  else $("deleteProgress").textContent = "";
}

$("btnClean").onclick = () => withBusy(async () => {
  if (!S.scan) { snack("warn", "请先扫描。"); return; }
  const n = S.scan.stats.totalChecked;
  if (!n) { snack("warn", "没有勾选任何条目。"); return; }
  const permanent = document.querySelector('input[name="delMode"]:checked').value === "permanent";
  await ensureProgressListener();
  showProgress(true);
  $("btnClean").disabled = true;
  try {
    const view = await call("delete_selected", {
      scope: "main",
      permanent,
      cleanEmptyDirs: $("cleanEmptyDirs").checked,
      cleanIndexLangs: $("cleanLangIndex")?.checked !== false,
    });
    S.scan.result.items = view.items;
    S.scan.stats = view.stats;
    const r = view.report;
    oplog(r.failed.length ? "err" : "ok",
      `清理完成：${r.deletedCount} 项，释放 ${r.freedHuman}${r.usedRecycleBin ? "（回收站）" : "（永久删除）"}，失败 ${r.failed.length} 项`);
    if (r.indexEntriesRemoved > 0) {
      oplog("ok", `已同步清理 ${r.indexFilesUpdated} 个索引文件（assets/indexes/*.json）中的 ${r.indexEntriesRemoved} 条其他语言记录`);
    }
    (r.indexWarnings || []).forEach((w) => oplog("err", `索引清理警告：${w}`));
    if (r.restoreRecorded > 0) {
      oplog("ok", `已记录 ${r.restoreRecorded} 个可联网下载还原的文件（语言 / 音频资源对象、依赖库），可在「文件还原」页勾选后重新下载`);
    }
    (r.restoreWarnings || []).forEach((w) => oplog("err", `还原记录警告：${w}`));
    r.failed.slice(0, 20).forEach((f) => oplog("err", `失败：${f.path} — ${f.error}`));
    $("deleteProgressBar").style.width = "100%";
    const idxTip = r.indexEntriesRemoved > 0 ? `，同步清理 ${r.indexEntriesRemoved} 条索引记录` : "";
    const restoreTip = r.restoreRecorded > 0 ? `，已记录 ${r.restoreRecorded} 个可联网下载还原的文件` : "";
    $("deleteProgress").textContent = `已完成：删除 ${r.deletedCount} 项，释放 ${r.freedHuman}${idxTip}${restoreTip}${r.failed.length ? `，失败 ${r.failed.length} 项` : ""}`;
    snack(r.failed.length ? "warn" : "ok", `已删除 ${r.deletedCount} 项，释放 ${r.freedHuman}${idxTip}${restoreTip}。`);
    renderStats(); renderContext(); CLEAN_PAGES.forEach(renderPage);
  } finally {
    $("btnClean").disabled = false;
  }
});

$("btnExport").onclick = () => withBusy(async () => {
  if (!S.scan) { snack("warn", "请先扫描。"); return; }
  const p = await call("pick_save_file", { defaultName: "mc-cleaner-清单.json" });
  if (!p) return;
  await call("export_report", { scope: "main", outPath: p });
  snack("ok", "清单已导出：" + p);
  oplog("ok", "导出清单：" + p);
});

// ---------------------------------------------------------------- 白名单

function renderWhitelist() {
  $("whitelistList").innerHTML = S.whitelist.map((w, i) =>
    `<span class="chip">${esc(w)} <b data-i="${i}" title="移除">×</b></span>`).join("");
  $("whitelistList").querySelectorAll("b").forEach((b) => {
    b.onclick = async () => {
      S.whitelist.splice(Number(b.dataset.i), 1);
      await call("save_whitelist", { list: S.whitelist });
      renderWhitelist();
    };
  });
}
$("btnWhitelistAdd").onclick = () => withBusy(async () => {
  const v = $("whitelistInput").value.trim();
  if (!v) return;
  if (!S.whitelist.includes(v)) {
    S.whitelist.push(v);
    await call("save_whitelist", { list: S.whitelist });
  }
  $("whitelistInput").value = "";
  renderWhitelist();
});

// ---------------------------------------------------------------- JAR 优化

async function refreshJarLists() {
  const dir = $("dirInput").value.trim();
  if (!dir) return;
  try {
    const list = await call("jar_candidates", { dir, version: $("versionSelect").value || null });
    const opts = list.map((j) =>
      `<option value="${esc(j.path)}">${esc(j.version_name)} — ${fmtSize(j.size)}</option>`).join("");
    for (const id of ["jarSelect", "menuJarSelect"]) {
      const sel = $(id), cur = sel.value;
      sel.innerHTML = opts || '<option value="">（未找到游戏 JAR，可手动选择）</option>';
      if ([...sel.options].some((o) => o.value === cur)) sel.value = cur;
    }
  } catch (_) { /* 已提示 */ }
}
$("btnJarRefresh").onclick = () => withBusy(refreshJarLists);
$("btnJarBrowse").onclick = () => withBusy(async () => {
  const p = await call("pick_file", { extensions: ["jar"], title: "游戏 JAR" });
  if (p) { $("jarSelect").innerHTML += `<option value="${esc(p)}" selected>${esc(p)}</option>`; $("jarSelect").value = p; }
});

$("btnJarAnalyze").onclick = () => withBusy(async () => {
  const path = $("jarSelect").value;
  if (!path) { snack("warn", "请先选择 JAR。"); return; }
  const a = await call("jar_analyze", { path });
  $("jarAnalysis").innerHTML = kvHtml([
    ["文件", a.path], ["大小", fmtSize(a.file_size)], ["条目数", a.entry_count],
    ["解压后", fmtSize(a.uncompressed_size)], ["压缩后", fmtSize(a.compressed_size)],
    ["签名文件", a.signature_entries.length + " 个"], ["重复条目", a.duplicate_entries + " 个"],
    ["直存条目", a.stored_entries + " 个"], ["已压缩资源", a.already_compressed_entries + " 个"],
  ]);
  oplog("ok", `JAR 分析：${a.path}（${a.entry_count} 条目）`);
});

$("btnJarOptimize").onclick = () => withBusy(async () => {
  const path = $("jarSelect").value;
  if (!path) { snack("warn", "请先选择 JAR。"); return; }
  const options = {
    strip_signatures: $("joStrip").checked, dedup: $("joDedup").checked,
    max_compression: $("joMax").checked, smart_store: $("joSmart").checked,
    keep_backup: $("joBackup").checked,
  };
  snack("ok", "优化中，请稍候…");
  const r = await call("jar_optimize", { path, options });
  const delta = r.before_size - r.after_size;
  $("jarResult").innerHTML = r.skipped
    ? `<div class="warn-item">${esc(r.message)}</div>`
    : `<div class="kv">${kvHtml([
        ["优化前", fmtSize(r.before_size)], ["优化后", fmtSize(r.after_size)],
        ["节省", fmtSize(Math.max(0, delta)) + (r.before_size ? `（${(Math.max(0, delta) / r.before_size * 100).toFixed(1)}%）` : "")],
        ["写入条目", r.entries_written], ["移除签名", r.removed_signatures.length],
        ["去重条目", r.removed_duplicates], ["备份", r.backup_path || "无"],
      ])}</div>`;
  oplog("ok", `JAR 优化：${path} ${fmtSize(r.before_size)} → ${fmtSize(r.after_size)}`);
  snack("ok", "优化完成。");
});

// ---------------------------------------------------------------- 主界面定制

document.querySelectorAll(".tab").forEach((b) => {
  b.onclick = () => {
    document.querySelectorAll(".tab").forEach((x) => x.classList.toggle("active", x === b));
    document.querySelectorAll(".mtab").forEach((m) => m.classList.toggle("active", m.id === "mtab-" + b.dataset.mtab));
  };
});
$("btnMenuJarBrowse").onclick = () => withBusy(async () => {
  const p = await call("pick_file", { extensions: ["jar"], title: "游戏 JAR" });
  if (p) { $("menuJarSelect").innerHTML += `<option value="${esc(p)}" selected>${esc(p)}</option>`; $("menuJarSelect").value = p; }
});

$("btnMenuLoad").onclick = () => withBusy(async () => {
  const jar = $("menuJarSelect").value;
  if (!jar) { snack("warn", "请先选择 JAR。"); return; }
  const snap = await call("menu_snapshot", { jar });
  S.menuJar = jar; S.menu = snap; S.langIdx = 0; S.langPage = 0; S.langEdits = {};
  $("menuEditor").classList.remove("hidden");
  closeTextPanel();
  renderMenuEntries(); renderLangSelect(); renderLangRows(); renderMisc();
  oplog("ok", `读取主界面：${jar}（${snap.entries.length} 个条目，${snap.langs.length} 个语言文件）`);
});

function renderMenuEntries() {
  const body = $("menuEntriesBody");
  body.innerHTML = S.menu.entries.map((e, i) => `
    <tr>
      <td>${KIND_LABEL[e.kind] || e.kind}</td>
      <td class="path" title="${esc(e.name)}">${esc(e.name)}</td>
      <td class="size">${fmtSize(e.size)}</td>
      <td>${e.has_original ? "有" : "无"}</td>
      <td>
        <button class="btn small" data-act="replace" data-i="${i}">替换文件</button>
        ${TEXT_KINDS.has(e.kind) ? `<button class="btn small" data-act="text" data-i="${i}">编辑文本</button>` : ""}
        ${e.has_original ? `<button class="btn small" data-act="restore" data-i="${i}">还原</button>` : ""}
      </td>
    </tr>`).join("");
  body.querySelectorAll("button").forEach((b) => {
    b.onclick = () => withBusy(() => menuEntryAction(b.dataset.act, S.menu.entries[Number(b.dataset.i)]));
  });
}

function closeTextPanel() {
  S.editingEntry = null;
  $("menuTextPanel").classList.add("hidden");
}
$("btnMenuTextCancel").onclick = closeTextPanel;
$("btnMenuTextSave").onclick = () => withBusy(async () => {
  const entry = S.editingEntry;
  if (!entry) return;
  const next = $("menuTextArea").value;
  await call("menu_replace_text", { jar: S.menuJar, entry: entry.name, text: next, keepBackup: true });
  snack("ok", `已保存 ${entry.name}`);
  oplog("ok", `编辑文本：${entry.name}`);
  closeTextPanel();
  await reloadMenu();
});

async function reloadMenu() {
  const snap = await call("menu_snapshot", { jar: S.menuJar });
  S.menu = snap;
  renderMenuEntries(); renderLangSelect(); renderLangRows(); renderMisc();
}

async function menuEntryAction(act, entry) {
  if (act === "replace") {
    const exts = TEXT_KINDS.has(entry.kind) ? ["txt", "json"] : ["png"];
    const src = await call("pick_file", { extensions: exts, title: KIND_LABEL[entry.kind] || "资源" });
    if (!src) return;
    if (exts[0] === "png") {
      const [cur, next] = await Promise.all([
        call("entry_png_size", { jar: S.menuJar, entry: entry.name }),
        call("file_png_size", { path: src }),
      ]);
      if (cur && next && (cur[0] !== next[0] || cur[1] !== next[1])) {
        snack("warn", `尺寸不一致：原图 ${cur[0]}×${cur[1]}，新图 ${next[0]}×${next[1]}，可能显示异常。`);
      }
    }
    const r = await call("menu_replace_file", { jar: S.menuJar, entry: entry.name, src, keepBackup: true });
    snack("ok", `已替换 ${entry.name}`);
    oplog("ok", `替换条目：${entry.name}（备份：${r.backup_path || "无"}）`);
  } else if (act === "text") {
    const text = await call("menu_read_text", { jar: S.menuJar, entry: entry.name });
    S.editingEntry = entry;
    $("menuTextTitle").textContent = `编辑 ${entry.name}`;
    $("menuTextArea").value = text;
    $("menuTextPanel").classList.remove("hidden");
    return;
  } else if (act === "restore") {
    await call("menu_restore_entry", { jar: S.menuJar, entry: entry.name });
    snack("ok", `已还原 ${entry.name}`);
    oplog("ok", `还原条目：${entry.name}`);
  }
  await reloadMenu();
}

$("btnMenuRestoreBak").onclick = () => withBusy(async () => {
  const jar = $("menuJarSelect").value;
  if (!jar) return;
  const p = await call("menu_restore_backup", { jar });
  snack("ok", "已从备份还原：" + p);
  oplog("ok", "整体还原 JAR：" + jar);
  if (S.menuJar === jar) await reloadMenu();
});

// ---- 界面文字 ----

function renderLangSelect() {
  const sel = $("menuLangSelect");
  sel.innerHTML = S.menu.langs.map((l, i) =>
    `<option value="${i}">${esc(l.lang_code || l.entry_name)}（${l.items.length} 键）</option>`).join("");
  sel.value = String(Math.min(S.langIdx, Math.max(0, S.menu.langs.length - 1)));
}
$("menuLangSelect").onchange = () => { S.langIdx = Number($("menuLangSelect").value); S.langPage = 0; renderLangRows(); };
$("menuLangSearch").addEventListener("input", () => { S.langPage = 0; renderLangRows(); });
$("menuLangCommon").onchange = () => { S.langPage = 0; renderLangRows(); };
$("btnLangPrev").onclick = () => { if (S.langPage > 0) { S.langPage--; renderLangRows(); } };
$("btnLangNext").onclick = () => { S.langPage++; renderLangRows(); };

async function keyLabel(key) {
  if (key in S.keyLabelCache) return S.keyLabelCache[key];
  let label = null;
  try { label = await call("common_key_label", { key }); } catch (_) { /* 忽略 */ }
  S.keyLabelCache[key] = label;
  return label;
}

async function renderLangRows() {
  const body = $("menuLangBody");
  const file = S.menu?.langs[S.langIdx];
  if (!file) { body.innerHTML = '<tr><td colspan="3" class="empty">该 JAR 未找到语言文件。</td></tr>'; $("menuLangInfo").textContent = ""; return; }
  const q = $("menuLangSearch").value.trim().toLowerCase();
  const commonOnly = $("menuLangCommon").checked;
  const edits = S.langEdits[file.entry_name] || {};
  let rows = file.items.map((it) => ({ ...it, value: edits[it.key] ?? it.value, dirty: it.key in edits }));
  if (q) rows = rows.filter((r) => r.key.toLowerCase().includes(q) || r.value.toLowerCase().includes(q));
  if (commonOnly) {
    const labels = await Promise.all(rows.map((r) => keyLabel(r.key)));
    rows = rows.filter((_, i) => labels[i]);
  }
  const pages = Math.max(1, Math.ceil(rows.length / LANG_PAGE_SIZE));
  S.langPage = Math.min(S.langPage, pages - 1);
  const slice = rows.slice(S.langPage * LANG_PAGE_SIZE, (S.langPage + 1) * LANG_PAGE_SIZE);
  const labels = await Promise.all(slice.map((r) => keyLabel(r.key)));
  $("menuLangInfo").textContent = `第 ${S.langPage + 1}/${pages} 页 · ${rows.length} 键 · 暂存改动 ${Object.keys(edits).length} 处`;
  body.innerHTML = slice.map((r, i) => `
    <tr>
      <td class="mono">${esc(r.key)}</td>
      <td class="muted">${esc(labels[i] || "")}</td>
      <td><input class="lang-input ${r.dirty ? "dirty" : ""}" data-key="${esc(r.key)}" value="${esc(r.value)}" spellcheck="false"></td>
    </tr>`).join("") || '<tr><td colspan="3" class="empty">无匹配键。</td></tr>';
  body.querySelectorAll(".lang-input").forEach((inp) => {
    inp.onchange = () => {
      const key = inp.dataset.key;
      const orig = file.items.find((x) => x.key === key)?.value;
      const bag = S.langEdits[file.entry_name] || (S.langEdits[file.entry_name] = {});
      if (inp.value === orig) { delete bag[key]; inp.classList.remove("dirty"); }
      else { bag[key] = inp.value; inp.classList.add("dirty"); }
      $("menuLangInfo").textContent = $("menuLangInfo").textContent.replace(/暂存改动 \d+ 处/, `暂存改动 ${Object.keys(bag).length} 处`);
    };
  });
}

$("btnMenuLangSave").onclick = () => withBusy(async () => {
  const file = S.menu?.langs[S.langIdx];
  if (!file) return;
  const bag = S.langEdits[file.entry_name] || {};
  const updates = Object.entries(bag);
  if (!updates.length) { snack("warn", "没有暂存的改动。"); return; }
  const r = await call("menu_replace_lang", { jar: S.menuJar, entry: file.entry_name, updates, keepBackup: true });
  for (const [k, v] of updates) {
    const it = file.items.find((x) => x.key === k);
    if (it) it.value = v;
  }
  delete S.langEdits[file.entry_name];
  renderLangRows();
  snack("ok", `已写入 ${updates.length} 处文字修改。`);
  oplog("ok", `语言修改：${file.entry_name}（${updates.length} 键，备份：${r.backup_path || "无"}）`);
});

// ---- 标语 / 名单 / 描述 ----

function renderMisc() {
  $("menuSplash").value = S.menu.splash ?? "";
  $("menuCredits").value = S.menu.credits ? S.menu.credits[1] : "";
  $("menuPackDesc").value = S.menu.pack_description ?? "";
}
$("btnMenuSplashSave").onclick = () => withBusy(async () => {
  const entry = S.menu.entries.find((e) => e.kind === "Splash");
  if (!entry) { snack("warn", "该 JAR 没有 splashes.txt。"); return; }
  await call("menu_replace_text", { jar: S.menuJar, entry: entry.name, text: $("menuSplash").value, keepBackup: true });
  S.menu.splash = $("menuSplash").value;
  snack("ok", "标语已保存。"); oplog("ok", "保存闪烁标语");
});
$("btnMenuCreditsSave").onclick = () => withBusy(async () => {
  if (!S.menu.credits) { snack("warn", "该 JAR 没有 texts/credits.json。"); return; }
  await call("menu_replace_text", { jar: S.menuJar, entry: S.menu.credits[0], text: $("menuCredits").value, keepBackup: true });
  S.menu.credits[1] = $("menuCredits").value;
  snack("ok", "名单已保存。"); oplog("ok", "保存终末之诗/名单");
});
$("btnMenuPackSave").onclick = () => withBusy(async () => {
  await call("menu_replace_pack_desc", { jar: S.menuJar, description: $("menuPackDesc").value, keepBackup: true });
  S.menu.pack_description = $("menuPackDesc").value;
  snack("ok", "描述已保存。"); oplog("ok", "保存资源包描述");
});

// ---------------------------------------------------------------- 打包单文件 MC

async function refreshPackVersions() {
  const dir = $("dirInput").value.trim();
  const box = $("packVersions");
  if (!dir) {
    box.innerHTML = '<div class="empty">请先在上方选择游戏目录。</div>';
    $("packDefault").innerHTML = "";
    return;
  }
  const versions = await call("list_versions", { dir });
  if (!versions.length) {
    box.innerHTML = '<div class="empty">该目录下没有找到任何版本。</div>';
    $("packDefault").innerHTML = "";
    return;
  }
  const top = $("versionSelect").value;
  const prev = new Set([...box.querySelectorAll("input[type=checkbox]:checked")].map((c) => c.value));
  box.innerHTML = versions.map((v) => {
    const checked = prev.size ? prev.has(v) : (top ? v === top : v === versions[0]);
    return `<label class="lang-box"><input type="checkbox" value="${esc(v)}" ${checked ? "checked" : ""}> ${esc(v)}</label>`;
  }).join("");
  box.querySelectorAll("input[type=checkbox]").forEach((cb) => { cb.onchange = syncPackDefaults; });
  syncPackDefaults();
}

function packSelectedVersions() {
  return [...$("packVersions").querySelectorAll("input[type=checkbox]:checked")].map((c) => c.value);
}

function syncPackDefaults() {
  const sel = $("packDefault");
  const cur = sel.value;
  const versions = packSelectedVersions();
  sel.innerHTML = versions.map((v) => `<option value="${esc(v)}">${esc(v)}</option>`).join("");
  if (versions.includes(cur)) sel.value = cur;
}

$("btnPackRefresh").onclick = () => withBusy(refreshPackVersions);

function renderPackPlan(p) {
  $("packResultCard").classList.remove("hidden");
  $("packPlanInfo").innerHTML = kvHtml([
    ["内嵌版本", p.versions.join("、")],
    ["含继承链", p.chainVersions.join("、")],
    ["默认启动版本", p.defaultVersion],
    ["解压目录", `exe 同级的 ${p.dataDir || ".minecraft"}（按原结构还原）`],
    ["版本隔离", p.isolated ? "是（gameDir 指向 versions/版本）" : "否"],
    ["Java 运行时", p.javaDir || "未找到"],
    ["文件数", `${p.fileCount} 个`],
    ["内嵌体积", fmtSize(p.totalBytes)],
    ["assets", fmtSize(p.assetsBytes)],
    ["libraries", fmtSize(p.librariesBytes)],
    ["versions", fmtSize(p.versionsBytes)],
    ["java25", fmtSize(p.javaBytes)],
    ["其他（mods / config / 存档等）", fmtSize(p.otherBytes || 0)],
  ]);
  $("packWarnings").innerHTML = (p.warnings || []).map((w) => `<div class="warn-item">${esc(w)}</div>`).join("");
  $("packResult").innerHTML = "";
}

$("btnPackPlan").onclick = () => withBusy(async () => {
  const dir = $("dirInput").value.trim();
  const versions = packSelectedVersions();
  if (!dir) { snack("warn", "请先选择游戏目录。"); return; }
  if (!versions.length) { snack("warn", "请至少勾选一个版本。"); return; }
  const p = await call("pack_plan", { dir, versions, defaultVersion: $("packDefault").value || versions[0] });
  renderPackPlan(p);
  $("packStatus").textContent = `可打包：${p.fileCount} 个文件，${fmtSize(p.totalBytes)}`;
  oplog("ok", `打包方案分析：${p.versions.join("、")}，共 ${p.fileCount} 个文件 / ${fmtSize(p.totalBytes)}`);
});

$("btnPackBrowse").onclick = () => withBusy(async () => {
  const p = await call("pick_save_file", { defaultName: "Steve.exe" });
  if (p) $("packOut").value = p;
});

let unlistenPack = null;
async function ensurePackListener() {
  if (unlistenPack || !window.__TAURI__?.event) return;
  unlistenPack = await window.__TAURI__.event.listen("pack-progress", (ev) => {
    const p = ev.payload || {};
    $("packProgressWrap").classList.remove("hidden");
    const total = p.totalBytes || p.bytes || 1;
    const pct = Math.min(100, Math.round(((p.bytes || 0) / total) * 100));
    $("packBar").style.width = pct + "%";
    $("packProgress").textContent = p.stage === "plan"
      ? `准备写入 ${p.files} 个文件…`
      : `${p.files}/${p.totalFiles} 个文件 · ${fmtSize(p.bytes)} / ${fmtSize(p.totalBytes)} · ${pct}%`;
  });
}

$("btnPackBuild").onclick = () => withBusy(async () => {
  const dir = $("dirInput").value.trim();
  const versions = packSelectedVersions();
  const outPath = $("packOut").value.trim();
  if (!dir) { snack("warn", "请先选择游戏目录。"); return; }
  if (!versions.length) { snack("warn", "请至少勾选一个版本。"); return; }
  if (!outPath) { snack("warn", "请先指定输出的 exe 路径。"); return; }
  await ensurePackListener();
  $("packBar").style.width = "0%";
  $("packProgressWrap").classList.remove("hidden");
  $("packStatus").textContent = "正在打包…";
  const r = await call("pack_build", {
    dir, versions, defaultVersion: $("packDefault").value || versions[0], outPath,
  });
  $("packBar").style.width = "100%";
  $("packStatus").textContent = `已生成 ${r.path}（${fmtSize(r.size)}）`;
  $("packResultCard").classList.remove("hidden");
  $("packResult").innerHTML = kvHtml([
    ["输出文件", r.path],
    ["文件大小", fmtSize(r.size)],
    ["内嵌文件数", `${r.fileCount} 个`],
    ["运行数据目录", `exe 同级的 ${r.dataDir}/（首次运行自动解压）`],
    ["玩家名", "exe 文件名（改名即更改玩家名）"],
  ]);
  snack("ok", "打包完成：" + r.path);
  oplog("ok", `打包单文件 MC：${r.path}（${fmtSize(r.size)}）`);
});

// ---------------------------------------------------------------- 游戏优化

const PRESETS = [
  ["potato", "1 · 极简", "能跑就行：视距 2、无粒子无阴影无云，适合核显 / 老机器。"],
  ["verylow", "2 · 很低", "视距 4，关闭大部分特效，帧率优先。"],
  ["low", "3 · 低", "视距 6，粒子最少，适合低配独显。"],
  ["mediumlow", "4 · 中低", "视距 8，开始有云和基础光照。"],
  ["balanced", "5 · 均衡", "视距 10，日常游玩推荐。"],
  ["mediumhigh", "6 · 中高", "视距 12，粒子减少档，阴影开启。"],
  ["high", "7 · 高", "视距 14，全部粒子、极致画质。"],
  ["veryhigh", "8 · 很高", "视距 18，背景不再暂停。"],
  ["ultra", "9 · 极致", "视距 24，帧率不设上限。"],
  ["extreme", "10 · 极限", "视距 32、关闭垂直同步、各向异性 16，全部拉满。"],
];

async function refreshOptimize() {
  const dir = $("dirInput").value.trim();
  if (!dir) { snack("warn", "请先选择游戏目录。"); return; }
  const st = await call("optimize_status", { dir, version: $("versionSelect").value || null });
  $("optStatus").textContent = st.exists
    ? `${st.path} · 支持调优的已有设置键 ${st.supported_keys.length} 个${st.backup_path ? " · 已有备份可还原" : ""}`
    : `未找到 ${st.path}，请先启动一次游戏生成设置文件。`;
  $("optKeys").innerHTML = st.supported_keys && st.supported_keys.length
    ? `<div class="muted">本次可调优的设置项（只改这些键，其余一律不动）：</div>
       <div class="chips">${st.supported_keys.map((k) => `<span class="chip" title="${esc(k.key)}">${esc(k.label)}：${esc(k.current)}</span>`).join("")}</div>`
    : "";
  $("presetRow").innerHTML = PRESETS.map(([key, name, desc]) => {
    const diff = st.previews[key] || [];
    const rows = diff.length
      ? diff.map((c) => `<div>${esc(c.label)}：<span class="old">${esc(c.old_value)}</span> → <span class="new">${esc(c.new_value)}</span></div>`).join("")
      : '<div class="muted">当前设置已符合该预设，无需改动。</div>';
    return `<div class="preset-card">
      <h4>${esc(name)}</h4><div class="muted">${esc(desc)}</div>
      <div class="count">${diff.length ? `将改动 ${diff.length} 项` : "无需改动"}</div>
      <div class="diff">${rows}</div>
      <button class="btn primary" data-preset="${key}" ${st.exists && diff.length ? "" : "disabled"}>应用（自动备份）</button>
    </div>`;
  }).join("");
  $("presetRow").querySelectorAll("button[data-preset]").forEach((b) => {
    b.onclick = () => withBusy(async () => {
      const r = await call("optimize_apply", { dir, version: $("versionSelect").value || null, preset: b.dataset.preset });
      snack("ok", `已应用 ${r.changes.length} 处改动，原文件已自动备份。`);
      oplog("ok", `options.txt 预设应用：${r.changes.length} 处（备份 ${r.backup_path}）`);
      await refreshOptimize();
    });
  });
  renderCustomForm(st);
}

// ---------------------------------------------------------------- 自定义设置

let optStatusCache = null;
const customEdits = new Map(); // key -> 用户输入的新值

function renderCustomForm(st) {
  optStatusCache = st;
  const sel = $("optCustomPreset");
  if (!sel.options.length) {
    sel.innerHTML = PRESETS.map(([k, n]) => `<option value="${k}">${esc(n)}</option>`).join("");
    sel.value = "balanced";
  }
  const keys = st.supported_keys || [];
  if (!keys.length) {
    $("optCustomBody").innerHTML =
      '<tr><td colspan="4" class="empty">未找到可调项（请先启动一次游戏生成 options.txt）。</td></tr>';
    return;
  }
  $("optCustomBody").innerHTML = keys.map((k) => `
    <tr>
      <td>${esc(k.label)}</td>
      <td class="mono">${esc(k.key)}</td>
      <td class="mono">${esc(k.current)}</td>
      <td><input type="text" class="lang-input custom-val" data-key="${esc(k.key)}"
                 value="${esc(customEdits.get(k.key) || "")}"
                 placeholder="${esc(k.current)}"></td>
    </tr>`).join("");
  $("optCustomBody").querySelectorAll(".custom-val").forEach((inp) => {
    inp.oninput = () => {
      const v = inp.value;
      if (v.trim()) customEdits.set(inp.dataset.key, v);
      else customEdits.delete(inp.dataset.key);
      inp.classList.toggle("dirty", !!v.trim() && v.trim() !== inp.placeholder);
    };
  });
}

function collectCustomEdits() {
  const edits = [];
  document.querySelectorAll("#optCustomBody .custom-val").forEach((inp) => {
    const v = inp.value.trim();
    if (v && v !== inp.placeholder) edits.push([inp.dataset.key, v]);
  });
  return edits;
}

$("btnOptCustomFill").onclick = () => {
  if (!optStatusCache) { snack("warn", "请先读取当前设置。"); return; }
  const key = $("optCustomPreset").value;
  const diff = (optStatusCache.previews || {})[key] || [];
  diff.forEach((c) => customEdits.set(c.key, c.new_value));
  renderCustomForm(optStatusCache);
  snack("ok", diff.length ? `已按「${key}」填入 ${diff.length} 项，可继续微调。` : "该预设无需改动。");
};

$("btnOptCustomClear").onclick = () => {
  customEdits.clear();
  if (optStatusCache) renderCustomForm(optStatusCache);
};

$("btnOptCustomApply").onclick = () => withBusy(async () => {
  const dir = $("dirInput").value.trim();
  if (!dir) { snack("warn", "请先选择游戏目录。"); return; }
  const edits = collectCustomEdits();
  if (!edits.length) { snack("warn", "没有填写任何要修改的值。"); return; }
  const r = await call("optimize_apply_custom", { dir, version: $("versionSelect").value || null, edits });
  customEdits.clear();
  snack("ok", `已写入 ${r.changes.length} 处自定义设置，原文件已自动备份。`);
  oplog("ok", `options.txt 自定义应用：${r.changes.length} 处（备份 ${r.backup_path}）`);
  await refreshOptimize();
});
$("btnOptRefresh").onclick = () => withBusy(refreshOptimize);
$("btnOptRestore").onclick = () => withBusy(async () => {
  const dir = $("dirInput").value.trim();
  if (!dir) return;
  const p = await call("optimize_restore", { dir, version: $("versionSelect").value || null });
  snack("ok", "已还原：" + p);
  oplog("ok", "options.txt 还原自 " + p);
  await refreshOptimize();
});
on("btnJumpTrace", () => showPage("trace"));

// ---------------------------------------------------------------- 文件还原（联网下载）

function fmtTime(ms) {
  if (!ms) return "";
  const d = new Date(ms);
  const pad = (n) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

/* 可勾选：未还原，且（原位置文件不存在 或 还有待写回的索引条目） */
function restoreCanSelect(c) {
  return !c.restored && (!c.exists_on_disk || (c.pending_index_refs || 0) > 0);
}

async function refreshRestore() {
  try {
    const list = await call("restore_candidates");
    S.restore = list || [];
    const valid = new Set(S.restore.filter(restoreCanSelect).map((c) => c.id));
    for (const id of [...S.restoreSel]) if (!valid.has(id)) S.restoreSel.delete(id);
    renderRestore();
  } catch (_) { /* call 已提示 */ }
}

function renderRestore() {
  const body = $("restoreBody");
  const list = S.restore || [];
  if (!list.length) {
    body.innerHTML = '<tr><td colspan="8" class="empty">还没有可联网下载还原的记录。在清理页清理掉语言 / 音频资源对象或依赖库后，它们会出现在这里。</td></tr>';
    $("restoreSummary").textContent = "已选 0 项 / 0 B";
    $("btnRestoreDo").disabled = true;
    $("restoreSelAll").checked = false;
    $("restoreSelAll").disabled = true;
    return;
  }
  let selCount = 0, selBytes = 0, canCount = 0;
  body.innerHTML = list.map((c) => {
    const canSel = restoreCanSelect(c);
    const checked = canSel && S.restoreSel.has(c.id);
    if (canSel) canCount++;
    if (checked) { selCount++; selBytes += c.size; }
    let status;
    if (c.restored) status = '<span class="muted">已还原</span>';
    else if (c.exists_on_disk && (c.pending_index_refs || 0) > 0) status = "文件已存在，待写回索引";
    else if (c.exists_on_disk) status = '<span class="muted">文件已存在（无需下载）</span>';
    else status = "可下载还原";
    return `<tr class="${c.restored ? "restored-row" : ""}">
      <td><input type="checkbox" class="rChk" data-id="${esc(c.id)}" ${checked ? "checked" : ""} ${canSel ? "" : "disabled"}></td>
      <td class="nowrap">${esc(fmtTime(c.cleaned_at_ms))}</td>
      <td class="nowrap">${esc(c.kind_label)}</td>
      <td>${esc(c.category)}</td>
      <td class="path" title="${esc(c.path)}">${esc(c.path)}</td>
      <td class="size">${fmtSize(c.size)}</td>
      <td class="mono" title="官方源（优先）：${esc(c.url)}${c.mirror_url ? `\n镜像源（失败回退）：${esc(c.mirror_url)}` : ""}">${esc(c.host)}${c.mirror_url ? ' <span class="muted">→ BMCLAPI</span>' : ""}</td>
      <td class="status-cell">${status}</td>
    </tr>`;
  }).join("");
  $("restoreSummary").textContent = `已选 ${selCount} 项 / ${fmtSize(selBytes)}`;
  $("btnRestoreDo").disabled = selCount === 0;
  const selAll = $("restoreSelAll");
  selAll.disabled = canCount === 0;
  selAll.checked = canCount > 0 && selCount === canCount;
}

$("restoreBody").addEventListener("change", (ev) => {
  const t = ev.target;
  if (!t.classList.contains("rChk")) return;
  if (t.checked) S.restoreSel.add(t.dataset.id); else S.restoreSel.delete(t.dataset.id);
  renderRestore();
});
$("restoreSelAll").addEventListener("change", () => {
  const checked = $("restoreSelAll").checked;
  S.restoreSel.clear();
  if (checked) S.restore.forEach((c) => { if (restoreCanSelect(c)) S.restoreSel.add(c.id); });
  renderRestore();
});
$("btnRestoreRefresh").onclick = () => withBusy(refreshRestore);
$("btnRestoreAll").onclick = () => {
  (S.restore || []).forEach((c) => { if (restoreCanSelect(c)) S.restoreSel.add(c.id); });
  renderRestore();
};
$("btnRestoreNone").onclick = () => { S.restoreSel.clear(); renderRestore(); };

/* 联网还原进度：后端通过 restore-progress 事件逐条回传 */
let unlistenRestore = null;
async function ensureRestoreListener() {
  if (unlistenRestore || !window.__TAURI__?.event) return;
  unlistenRestore = await window.__TAURI__.event.listen("restore-progress", (ev) => {
    const p = ev.payload || {};
    const total = p.total || 1;
    const pct = Math.min(100, Math.round(((p.processed || 0) / total) * 100));
    $("restoreProgressWrap").classList.remove("hidden");
    $("restoreProgressBar").style.width = pct + "%";
    $("restoreProgress").textContent = `${p.processed}/${p.total} · ${p.label || ""} · ${p.message || ""}`;
  });
}
function showRestoreProgress(show) {
  const wrap = $("restoreProgressWrap");
  if (!wrap) return;
  wrap.classList.toggle("hidden", !show);
  if (show) { $("restoreProgressBar").style.width = "0%"; $("restoreProgress").textContent = "准备中…"; }
}

$("btnRestoreDo").onclick = () => withBusy(async () => {
  if (!S.restoreSel.size) { snack("warn", "请先勾选要还原的文件。"); return; }
  const ids = [...S.restoreSel];
  await ensureRestoreListener();
  showRestoreProgress(true);
  $("restoreProgress").textContent = `准备下载 ${ids.length} 项…`;
  $("btnRestoreDo").disabled = true;
  try {
    const r = await call("restore_download_items", { ids });
    const okCount = r.downloaded_count + r.already_present_count;
    const mirrorTip = r.mirror_downloads ? `，其中镜像源 ${r.mirror_downloads} 项` : "";
    (r.failed || []).forEach((f) => oplog("err", `还原失败：${f.path} — ${f.error}`));
    (r.warnings || []).forEach((w) => oplog("err", "还原警告：" + w));
    oplog(r.failed.length ? "err" : "ok",
      `联网还原完成：下载 ${r.downloaded_count} 项${mirrorTip}${r.already_present_count ? `，本地已存在 ${r.already_present_count} 项` : ""}${r.index_entries_restored ? `，写回 ${r.index_entries_restored} 条资源索引记录` : ""}，失败 ${r.failed.length} 项`);
    $("restoreProgressBar").style.width = "100%";
    $("restoreProgress").textContent = `已完成：成功 ${okCount} 项${r.index_entries_restored ? `，写回 ${r.index_entries_restored} 条索引` : ""}${r.failed.length ? `，失败 ${r.failed.length} 项` : ""}`;
    snack(r.failed.length ? "warn" : "ok",
      `已还原 ${okCount} 项${r.index_entries_restored ? `，写回 ${r.index_entries_restored} 条索引` : ""}${r.failed.length ? `，${r.failed.length} 项失败（详见操作日志）` : ""}。`);
  } finally {
    $("btnRestoreDo").disabled = false;
  }
  await refreshRestore();
});

$("btnRestoreClear").onclick = () => withBusy(async () => {
  const n = await call("restore_clear_history", { restoredOnly: true });
  if (!n) { snack("warn", "没有已还原的记录可清除。"); return; }
  oplog("ok", `清除已还原的还原记录 ${n} 条`);
  snack("ok", `已清除 ${n} 条已还原记录。`);
  await refreshRestore();
});
// ---------------------------------------------------------------- 警告与日志

function renderWarnings(warnings) {
  $("warnList").innerHTML = (warnings && warnings.length)
    ? warnings.map((w) => `<div class="warn-item">${esc(w)}</div>`).join("")
    : '<div class="empty">暂无警告。</div>';
}
$("btnClearLog").onclick = () => { $("opLog").innerHTML = ""; };

// ---------------------------------------------------------------- 依赖库保护前缀

function renderLibPrefixes() {
  $("libPrefixes").textContent = S.libPrefixes.join("  ") || "无";
  $("libPrefixList").innerHTML = S.libPrefixDraft.length
    ? S.libPrefixDraft.map((p, i) => `<span class="chip">${esc(p)}<button class="chip-x" data-i="${i}" title="移除">×</button></span>`).join("")
    : '<span class="muted">（空 = 不保护任何前缀）</span>';
}

$("btnLibPrefixEdit").onclick = () => {
  S.libPrefixDraft = [...S.libPrefixes];
  renderLibPrefixes();
  $("libPrefixPanel").classList.remove("hidden");
  $("libPrefixInput").focus();
};
$("btnLibPrefixCancel").onclick = () => $("libPrefixPanel").classList.add("hidden");

function addLibPrefix() {
  const raw = $("libPrefixInput").value.trim();
  if (!raw) return;
  let v = raw.replace(/\\/g, "/").toLowerCase();
  v = v.replace(/^\/+/, "");
  if (!v.endsWith("/")) v += "/";
  if (!S.libPrefixDraft.includes(v)) S.libPrefixDraft.push(v);
  $("libPrefixInput").value = "";
  renderLibPrefixes();
}
$("btnLibPrefixAdd").onclick = addLibPrefix;
$("libPrefixInput").addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); addLibPrefix(); } });
$("libPrefixList").onclick = (e) => {
  const b = e.target.closest(".chip-x");
  if (!b) return;
  S.libPrefixDraft.splice(Number(b.dataset.i), 1);
  renderLibPrefixes();
};
$("btnLibPrefixReset").onclick = () => withBusy(async () => {
  S.libPrefixDraft = await call("default_library_prefixes");
  renderLibPrefixes();
});
$("btnLibPrefixSave").onclick = () => withBusy(async () => {
  S.libPrefixes = await call("save_library_prefixes", { prefixes: S.libPrefixDraft });
  renderLibPrefixes();
  $("libPrefixPanel").classList.add("hidden");
  snack("ok", "保护前缀已保存，重新扫描生效。");
  oplog("ok", `保护前缀更新：${S.libPrefixes.join("  ") || "无"}`);
});

// ---------------------------------------------------------------- Java 搜索与手动路径

function renderJavaDiscovery() {
  const d = S.javaDiscovery;
  const status = $("javaDiscoveryStatus");
  const listEl = $("javaDiscoveredList");
  if (!d) {
    status.className = "java-status muted";
    status.textContent = "等待选择游戏目录后自动搜索 Java…";
    listEl.innerHTML = "";
    return;
  }

  const insts = d.installations || [];
  const gameCount = insts.filter((x) => !x.isManual).length;
  const manualCount = insts.filter((x) => x.isManual).length;

  if (d.foundInGame) {
    status.className = "java-status ok";
    status.textContent = `已在游戏文件夹内自动找到 ${gameCount} 个 Java${manualCount ? `，另手动添加 ${manualCount} 个` : ""}。点击顶部「开始扫描」即可查找无用内容。`;
  } else if (insts.length) {
    status.className = "java-status warn";
    status.textContent = `游戏文件夹内未找到 Java，当前将使用手动添加的 ${insts.length} 个 Java 路径。`;
  } else {
    status.className = "java-status warn";
    status.textContent = "游戏文件夹内未找到 Java，请在下方手动添加 Java 路径（可选择 JDK/JRE 目录或 java.exe）。";
  }

  const chips = insts.map((j) => {
    const ver = j.majorVersion ? `Java ${j.majorVersion}` : (j.version ? `Java ${j.version}` : "Java");
    return `<span class="chip ${j.isManual ? "manual" : ""}" title="${esc(j.root)}">${esc(ver)} · ${esc(j.source)}：${esc(j.root)}</span>`;
  });
  const manualTags = S.javaManualPaths.map((p, i) => {
    const invalid = (d.invalidManualPaths || []).includes(p);
    return `<span class="chip manual" title="${esc(p)}">手动路径${invalid ? "（无效）" : ""}：${esc(p)} <button class="chip-x" data-ji="${i}" title="移除">×</button></span>`;
  });
  listEl.innerHTML = [...chips, ...manualTags].join("") || '<span class="muted">暂无可用 Java 路径。</span>';
}

async function refreshJavaDiscovery() {
  const dir = $("dirInput").value.trim();
  const version = $("versionSelect").value || null;
  try {
    S.javaDiscovery = await call("discover_javas", {
      dir,
      version,
      manualPaths: S.javaManualPaths,
    });
    renderJavaDiscovery();
  } catch (_) { /* 已提示 */ }
}

async function addManualJavaPath(raw) {
  const val = (raw || "").trim();
  if (!val) return;
  if (!S.javaManualPaths.includes(val)) {
    S.javaManualPaths = await call("save_java_paths", { list: [...S.javaManualPaths, val] });
  }
  $("javaPathInput").value = "";
  await refreshJavaDiscovery();
  if ((S.javaDiscovery?.invalidManualPaths || []).includes(val)) {
    snack("warn", "该路径下未检测到 java.exe，请确认是否选对了 JDK/JRE 目录。");
  } else {
    snack("ok", "已添加 Java 路径。");
    oplog("ok", "添加 Java 路径：" + val);
  }
}

$("btnJavaAdd").onclick = () => withBusy(() => addManualJavaPath($("javaPathInput").value));
$("javaPathInput").addEventListener("keydown", (e) => {
  if (e.key === "Enter") { e.preventDefault(); $("btnJavaAdd").onclick(); }
});
$("btnJavaBrowseDir").onclick = () => withBusy(async () => {
  const p = await call("pick_folder");
  if (p) await addManualJavaPath(p);
});
$("btnJavaBrowseExe").onclick = () => withBusy(async () => {
  const p = await call("pick_file", { extensions: ["exe"], title: "java.exe" });
  if (p) await addManualJavaPath(p);
});
$("btnJavaRescan").onclick = () => withBusy(async () => {
  await refreshJavaDiscovery();
  snack("ok", S.javaDiscovery?.foundInGame
    ? `搜索完成，在游戏文件夹内找到 ${S.javaDiscovery.installations.filter((x) => !x.isManual).length} 个 Java。`
    : "游戏文件夹内未找到 Java，可手动添加路径。");
});
$("javaDiscoveredList").onclick = (e) => {
  const b = e.target.closest(".chip-x");
  if (!b) return;
  const idx = Number(b.dataset.ji);
  withBusy(async () => {
    const next = [...S.javaManualPaths];
    next.splice(idx, 1);
    S.javaManualPaths = await call("save_java_paths", { list: next });
    await refreshJavaDiscovery();
  });
};

// ---------------------------------------------------------------- 初始化

(async function init() {
  showPage("language");
  renderKeepLangs();
  try {
    S.whitelist = await call("get_whitelist");
    renderWhitelist();
    S.libPrefixes = await call("protected_prefixes");
    S.libPrefixDraft = [...S.libPrefixes];
    renderLibPrefixes();
    S.javaManualPaths = await call("get_java_paths");
    const dirs = await call("default_dirs");
    if (dirs.length && !$("dirInput").value) {
      $("dirInput").value = dirs[0];
      await refreshVersions();
    }
    await refreshJavaDiscovery();
    oplog("ok", "前端就绪（Tauri + JS）。");
  } catch (e) {
    oplog("err", "初始化失败：" + e);
  }
})();
