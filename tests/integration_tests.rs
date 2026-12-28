use mc_cleaner::assets_scanner::scan_assets;
use mc_cleaner::config_scanner::scan_configs;
use mc_cleaner::deleter::{delete_items, export_scan_report};
use mc_cleaner::models::{CategoryType, CleanOptions, McPaths, ScanItem};
use mc_cleaner::path_resolver::{discover_versions, resolve_mc_paths};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{Cursor, Write};
use std::path::Path;
use tempfile::TempDir;
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

fn write_obj(assets_dir: &Path, obj_hash: &str, content: &[u8]) {
    let p = assets_dir
        .join("objects")
        .join(&obj_hash[..2])
        .join(obj_hash);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, content).unwrap();
}

fn create_mock_jar(path: &Path, files: &[(&str, &[u8])]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let f = File::create(path).unwrap();
    let mut zw = ZipWriter::new(f);
    let opts = SimpleFileOptions::default();
    for (name, data) in files {
        zw.start_file(*name, opts).unwrap();
        zw.write_all(data).unwrap();
    }
    zw.finish().unwrap();
}

fn create_nested_jar_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut zw = ZipWriter::new(Cursor::new(&mut buf));
        let opts = SimpleFileOptions::default();
        for (name, data) in files {
            zw.start_file(*name, opts).unwrap();
            zw.write_all(data).unwrap();
        }
        zw.finish().unwrap();
    }
    buf
}

#[test]
fn test_scan_languages_and_shared_hash_protection() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let assets = root.join("assets");
    let indexes = assets.join("indexes");
    fs::create_dir_all(&indexes).unwrap();

    let h_zh = format!("aa{}", "1".repeat(38));
    let h_fr = format!("bb{}", "2".repeat(38));
    let h_shared = format!("cc{}", "3".repeat(38));
    let h_music = format!("dd{}", "4".repeat(38));
    let h_sounds_json = format!("ee{}", "5".repeat(38));

    write_obj(&assets, &h_zh, br#"{"a":"1"}"#);
    write_obj(&assets, &h_fr, br#"{"a":"2"}"#);
    write_obj(&assets, &h_shared, br#"{"a":"shared"}"#);
    write_obj(&assets, &h_music, b"OGGDATA");
    write_obj(&assets, &h_sounds_json, br#"{"event":{}}"#);

    let index_120 = serde_json::json!({
        "objects": {
            "minecraft/lang/zh_cn.json": {"hash": h_zh, "size": 9},
            "minecraft/lang/fr_fr.json": {"hash": h_fr, "size": 9},
            "minecraft/lang/ja_jp.json": {"hash": h_shared, "size": 14},
            "minecraft/sounds/music/menu/menu1.ogg": {"hash": h_music, "size": 7},
            "minecraft/sounds.json": {"hash": h_sounds_json, "size": 12},
        }
    });
    let index_119 = serde_json::json!({
        "objects": {
            "minecraft/lang/en_gb.json": {"hash": h_shared, "size": 14},
        }
    });

    fs::write(indexes.join("1.20.json"), index_120.to_string()).unwrap();
    fs::write(indexes.join("1.19.json"), index_119.to_string()).unwrap();

    let paths = McPaths {
        instance_dir: root.to_path_buf(),
        mc_root: root.to_path_buf(),
        assets_dir: Some(assets),
        saves_dir: None,
        mods_dir: None,
        config_dir: None,
        resourcepacks_dir: None,
        is_version_isolated: false,
        version_name: None,
    };
    let opts = CleanOptions {
        keep_languages: ["zh_cn", "en_us", "en_gb"]
            .into_iter()
            .map(String::from)
            .collect(),
        audio_subcategories: ["music"].into_iter().map(String::from).collect(),
        ..CleanOptions::default()
    };

    let (items, langs, warnings) = scan_assets(&paths, &opts);
    assert!(warnings.is_empty());
    assert!(langs.contains(&"fr_fr".to_string()));
    assert!(langs.contains(&"zh_cn".to_string()));

    let flagged_hashes: HashSet<String> = items
        .iter()
        .filter_map(|it| it.meta.get("hash").cloned())
        .collect();
    assert!(flagged_hashes.contains(&h_fr));
    assert!(flagged_hashes.contains(&h_music));
    assert!(!flagged_hashes.contains(&h_zh));
    assert!(!flagged_hashes.contains(&h_shared));
    assert!(!flagged_hashes.contains(&h_sounds_json));
}

#[test]
fn test_orphaned_mods_and_saves_in_config() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let mods_dir = root.join("mods");
    let saves_dir = root.join("saves");
    let config_dir = root.join("config");
    fs::create_dir_all(&mods_dir).unwrap();
    fs::create_dir_all(&saves_dir).unwrap();
    fs::create_dir_all(&config_dir).unwrap();

    fs::create_dir_all(saves_dir.join("SurvivalWorld")).unwrap();
    fs::create_dir_all(saves_dir.join("CreativeLab")).unwrap();

    create_mock_jar(
        &mods_dir.join("jei-1.20.1.jar"),
        &[(
            "fabric.mod.json",
            br#"{"id":"jei","name":"Just Enough Items"}"#,
        )],
    );
    let nested = create_nested_jar_bytes(&[(
        "fabric.mod.json",
        br#"{"id":"cloth-config","name":"Cloth Config"}"#,
    )]);
    create_mock_jar(
        &mods_dir.join("create-mc1.20.1.jar"),
        &[
            (
                "META-INF/mods.toml",
                br#"[[mods]]
modId="create"
displayName="Create"
"#,
            ),
            ("META-INF/jars/cloth-config-11.0.jar", &nested),
        ],
    );
    create_mock_jar(
        &mods_dir.join("sodium.jar.disabled"),
        &[("fabric.mod.json", br#"{"id":"sodium","name":"Sodium"}"#)],
    );

    fs::write(config_dir.join("fml.toml"), "x=1").unwrap();
    fs::write(config_dir.join("jei-client.toml"), "x=1").unwrap();
    fs::write(config_dir.join("create-common.toml"), "x=1").unwrap();
    fs::write(config_dir.join("cloth-config.json"), "{}").unwrap();
    fs::write(config_dir.join("sodium-options.json"), "{}").unwrap();
    fs::write(config_dir.join("whitelisted_mod.toml"), "keep=true").unwrap();

    fs::write(config_dir.join("old_removed_mod.toml"), "unused=1").unwrap();
    let old_dir = config_dir.join("thaumcraft_legacy");
    fs::create_dir_all(&old_dir).unwrap();
    fs::write(old_dir.join("main.cfg"), "abc").unwrap();

    let jm_sp = config_dir.join("journeymap").join("data").join("sp");
    fs::create_dir_all(jm_sp.join("SurvivalWorld")).unwrap();
    fs::create_dir_all(jm_sp.join("DeletedWorld2024")).unwrap();
    fs::write(jm_sp.join("DeletedWorld2024").join("map.dat"), b"12345").unwrap();

    let custom_world_cfg = config_dir.join("jei").join("world_presets");
    fs::create_dir_all(custom_world_cfg.join("SurvivalWorld")).unwrap();
    fs::create_dir_all(custom_world_cfg.join("OldDeletedSave")).unwrap();
    fs::create_dir_all(custom_world_cfg.join("default")).unwrap();

    let paths = McPaths {
        instance_dir: root.to_path_buf(),
        mc_root: root.to_path_buf(),
        assets_dir: None,
        saves_dir: Some(saves_dir),
        mods_dir: Some(mods_dir),
        config_dir: Some(config_dir),
        resourcepacks_dir: None,
        is_version_isolated: false,
        version_name: None,
    };
    let mut opts = CleanOptions::default();
    opts.config_whitelist
        .insert("whitelisted_mod.toml".to_string());

    let (items, saves, mods, warnings) = scan_configs(&paths, &opts);
    assert!(warnings.is_empty());
    assert_eq!(saves, vec!["CreativeLab", "SurvivalWorld"]);
    assert!(mods.len() >= 4);

    let save_flagged: HashSet<String> = items
        .iter()
        .filter(|i| i.category == CategoryType::ConfigSave)
        .map(|i| i.path.file_name().unwrap().to_string_lossy().to_string())
        .collect();
    let mod_flagged: HashSet<String> = items
        .iter()
        .filter(|i| i.category == CategoryType::ConfigMod)
        .map(|i| i.path.file_name().unwrap().to_string_lossy().to_string())
        .collect();

    assert_eq!(
        save_flagged,
        ["DeletedWorld2024", "OldDeletedSave"]
            .into_iter()
            .map(String::from)
            .collect()
    );
    assert!(mod_flagged.contains("old_removed_mod.toml"));
    assert!(mod_flagged.contains("thaumcraft_legacy"));
    assert!(!mod_flagged.contains("fml.toml"));
    assert!(!mod_flagged.contains("jei-client.toml"));
    assert!(!mod_flagged.contains("create-common.toml"));
    assert!(!mod_flagged.contains("cloth-config.json"));
    assert!(!mod_flagged.contains("sodium-options.json"));
    assert!(!mod_flagged.contains("whitelisted_mod.toml"));
}

#[test]
fn test_version_isolation_and_deleter() {
    let tmp = TempDir::new().unwrap();
    let mc_root = tmp.path().join(".minecraft");
    fs::create_dir_all(mc_root.join("assets").join("indexes")).unwrap();
    let ver_dir = mc_root.join("versions").join("1.20.1-Forge");
    fs::create_dir_all(ver_dir.join("mods")).unwrap();
    fs::create_dir_all(ver_dir.join("config")).unwrap();
    fs::create_dir_all(ver_dir.join("saves")).unwrap();

    let versions = discover_versions(&mc_root);
    assert_eq!(versions, vec!["1.20.1-Forge"]);

    let paths = resolve_mc_paths(&mc_root, Some("1.20.1-Forge"), None);
    assert!(paths.is_version_isolated);
    assert_eq!(paths.instance_dir, fs::canonicalize(&ver_dir).unwrap());
    assert_eq!(
        paths.assets_dir.unwrap(),
        fs::canonicalize(mc_root.join("assets")).unwrap()
    );

    let sub = ver_dir.join("config").join("nested_empty");
    fs::create_dir_all(&sub).unwrap();
    let f1 = sub.join("dead.toml");
    fs::write(&f1, "a=1").unwrap();

    let items = vec![ScanItem {
        path: f1.clone(),
        category: CategoryType::ConfigMod,
        sub_category: "test".to_string(),
        size: 3,
        reason: "test".to_string(),
        relative_label: "config/nested_empty/dead.toml".to_string(),
        checked: true,
        is_dir: false,
        file_count: 1,
        meta: BTreeMap::new(),
    }];

    let report = tmp.path().join("report.json");
    export_scan_report(&items, &report).unwrap();
    assert!(report.is_file());

    let summary = delete_items::<fn(usize, usize, &str)>(&items, true, true, 64, None);
    assert_eq!(summary.deleted_count, 1);
    assert!(summary.failed.is_empty());
    assert!(!f1.exists());
    assert!(!sub.exists());
    assert!(ver_dir.join("config").exists());
}

// ===================== 使用痕迹扫描 =====================

#[test]
fn test_trace_scan_flags_only_runtime_traces() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    // 运行痕迹
    fs::create_dir_all(root.join("logs")).unwrap();
    fs::write(root.join("logs").join("latest.log"), b"log-content").unwrap();
    fs::create_dir_all(root.join("crash-reports")).unwrap();
    fs::write(root.join("crash-reports").join("crash-1.txt"), b"crash").unwrap();
    fs::create_dir_all(root.join(".mixin.out")).unwrap();
    fs::write(root.join(".mixin.out").join("mixin.json"), b"{}").unwrap();
    fs::write(root.join("hs_err_pid1234.log"), b"jvm-dump").unwrap();

    // 用户数据：绝不能被标记
    fs::create_dir_all(root.join("saves").join("MyWorld")).unwrap();
    fs::write(
        root.join("saves").join("MyWorld").join("level.dat"),
        b"world",
    )
    .unwrap();
    fs::create_dir_all(root.join("mods")).unwrap();
    fs::write(root.join("mods").join("jei.jar"), b"mod").unwrap();
    fs::write(root.join("usercache.json"), b"{}").unwrap();

    let paths = McPaths {
        instance_dir: root.to_path_buf(),
        mc_root: root.to_path_buf(),
        assets_dir: None,
        saves_dir: Some(root.join("saves")),
        mods_dir: Some(root.join("mods")),
        config_dir: None,
        resourcepacks_dir: None,
        is_version_isolated: false,
        version_name: None,
    };

    let opts = CleanOptions::default();
    let (items, warnings) = mc_cleaner::traces_scanner::scan_traces(&paths, &opts);
    assert!(warnings.is_empty());

    let names: HashSet<String> = items
        .iter()
        .map(|i| i.path.file_name().unwrap().to_string_lossy().to_string())
        .collect();
    assert!(names.contains("logs"));
    assert!(names.contains("crash-reports"));
    assert!(names.contains(".mixin.out"));
    assert!(names.contains("hs_err_pid1234.log"));
    assert!(!names.contains("saves"));
    assert!(!names.contains("mods"));
    assert!(!names.contains("usercache.json"), "账号缓存默认不扫描");
    assert!(items.iter().all(|i| i.category == CategoryType::Trace));
    assert!(items.iter().all(|i| i.checked), "常规痕迹默认勾选");

    // 显式开启账号缓存后出现，且默认不勾选
    let opts2 = CleanOptions {
        trace_account_files: true,
        ..CleanOptions::default()
    };
    let (items2, _) = mc_cleaner::traces_scanner::scan_traces(&paths, &opts2);
    let acc = items2
        .iter()
        .find(|i| i.path.file_name().unwrap() == "usercache.json")
        .expect("应包含 usercache.json");
    assert!(!acc.checked, "账号缓存默认不勾选");

    // 关闭总开关后不产生任何条目
    let opts3 = CleanOptions {
        scan_traces: false,
        ..CleanOptions::default()
    };
    let (items3, _) = mc_cleaner::traces_scanner::scan_traces(&paths, &opts3);
    assert!(items3.is_empty());
}

// ===================== JAR 优化 =====================

fn create_stored_jar(path: &Path, files: &[(&str, &[u8])]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let f = File::create(path).unwrap();
    let mut zw = ZipWriter::new(f);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, data) in files {
        zw.start_file(*name, opts).unwrap();
        zw.write_all(data).unwrap();
    }
    zw.finish().unwrap();
}

#[test]
fn test_jar_optimize_strips_signature_and_recompresses() {
    use mc_cleaner::jar_optimizer::{analyze_jar, optimize_jar, JarOptimizeOptions};
    use std::io::Read;

    let tmp = TempDir::new().unwrap();
    let jar = tmp
        .path()
        .join("versions")
        .join("1.20.1")
        .join("1.20.1.jar");

    let big_class = vec![b'A'; 200_000];
    let png_like = vec![7u8; 4096];
    create_stored_jar(
        &jar,
        &[
            ("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\n"),
            ("META-INF/MOJANG.SF", b"Signature-Version: 1.0\n"),
            ("META-INF/MOJANG.RSA", b"binary-signature"),
            ("net/minecraft/Main.class", &big_class),
            ("assets/minecraft/textures/stone.png", &png_like),
        ],
    );

    let before = fs::metadata(&jar).unwrap().len();

    // 分析：能识别出签名文件
    let analysis = analyze_jar(&jar).unwrap();
    assert_eq!(analysis.entry_count, 5);
    assert_eq!(analysis.signature_entries.len(), 2);
    assert_eq!(analysis.duplicate_entries, 0);

    let opts = JarOptimizeOptions::default();
    let res = optimize_jar::<fn(usize, usize, &str)>(&jar, &opts, None).unwrap();
    assert!(!res.skipped, "Stored → Deflate 必然变小");
    assert!(res.after_size < before);
    assert_eq!(res.removed_signatures.len(), 2);
    assert!(res.backup_path.as_ref().unwrap().is_file(), "应保留备份");

    // 结果可正常读取、条目数正确、签名已移除、内容未损坏
    let f = File::open(&jar).unwrap();
    let mut archive = zip::ZipArchive::new(f).unwrap();
    assert_eq!(archive.len(), 3);
    let mut names = Vec::new();
    for i in 0..archive.len() {
        names.push(archive.by_index(i).unwrap().name().to_string());
    }
    assert!(!names
        .iter()
        .any(|n| n.ends_with(".SF") || n.ends_with(".RSA")));
    assert_eq!(names[0], "META-INF/MANIFEST.MF", "MANIFEST 应排在最前");

    let mut buf = Vec::new();
    archive
        .by_name("net/minecraft/Main.class")
        .unwrap()
        .read_to_end(&mut buf)
        .unwrap();
    assert_eq!(buf.len(), big_class.len());
    assert!(buf.iter().all(|b| *b == b'A'));

    // 原始文件仍可通过备份还原
    assert!(fs::metadata(res.backup_path.unwrap()).unwrap().len() == before);
}

#[test]
fn test_find_game_jars() {
    use mc_cleaner::jar_optimizer::find_game_jars;

    let tmp = TempDir::new().unwrap();
    let mc_root = tmp.path().join(".minecraft");
    let vdir = mc_root.join("versions").join("1.21.4-Fabric");
    create_stored_jar(&vdir.join("1.21.4-Fabric.jar"), &[("a.txt", b"x")]);
    // mods 目录里的 jar 不应被当作游戏本体
    let mods = vdir.join("mods");
    fs::create_dir_all(&mods).unwrap();
    create_stored_jar(&mods.join("jei.jar"), &[("fabric.mod.json", b"{}")]);

    let paths = resolve_mc_paths(&mc_root, Some("1.21.4-Fabric"), None);
    let jars = find_game_jars(&paths);
    assert_eq!(jars.len(), 1);
    assert_eq!(jars[0].version_name, "1.21.4-Fabric");
    assert!(jars[0].path.ends_with("1.21.4-Fabric.jar"));
}

// ===================== 主界面定制 =====================

#[test]
fn test_menu_snapshot_and_replace_logo() {
    use mc_cleaner::jar_editor::{
        build_lang_replacement, classify_entry, load_menu_snapshot, png_dimensions, read_entry,
        restore_from_backup, write_entries, EntryReplacement, MenuEntryKind,
    };

    // 分类规则
    assert_eq!(
        classify_entry("assets/minecraft/textures/gui/title/minecraft.png"),
        Some(MenuEntryKind::Logo)
    );
    assert_eq!(
        classify_entry("assets/minecraft/textures/gui/title/background/panorama_0.png"),
        Some(MenuEntryKind::Panorama)
    );
    assert_eq!(
        classify_entry("assets/minecraft/textures/gui/options_background.png"),
        Some(MenuEntryKind::Background)
    );
    assert_eq!(
        classify_entry("assets/minecraft/texts/splashes.txt"),
        Some(MenuEntryKind::Splash)
    );
    assert_eq!(
        classify_entry("assets/minecraft/lang/zh_cn.json"),
        Some(MenuEntryKind::Lang)
    );
    assert_eq!(
        classify_entry("assets/othermod/textures/gui/title/minecraft.png"),
        None
    );
    assert_eq!(
        classify_entry("assets/minecraft/textures/block/stone.png"),
        None
    );

    // 构造一个带主界面资源的 jar
    let tmp = TempDir::new().unwrap();
    let jar = tmp
        .path()
        .join("versions")
        .join("1.20.1")
        .join("1.20.1.jar");

    let mut fake_png = b"\x89PNG\r\n\x1a\n".to_vec();
    fake_png.extend_from_slice(&[0, 0, 0, 13]);
    fake_png.extend_from_slice(b"IHDR");
    fake_png.extend_from_slice(&256u32.to_be_bytes());
    fake_png.extend_from_slice(&64u32.to_be_bytes());
    fake_png.extend_from_slice(&[8, 6, 0, 0, 0]);
    fake_png.extend_from_slice(&[0u8; 64]);
    assert_eq!(png_dimensions(&fake_png), Some((256, 64)));

    let lang =
        r#"{"menu.singleplayer":"单人游戏","menu.quit":"退出游戏","item.stick":"木棍"}"#.as_bytes();

    create_stored_jar(
        &jar,
        &[
            ("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\n"),
            (
                "assets/minecraft/textures/gui/title/minecraft.png",
                &fake_png,
            ),
            (
                "assets/minecraft/textures/gui/title/background/panorama_0.png",
                &fake_png,
            ),
            (
                "assets/minecraft/textures/gui/options_background.png",
                &fake_png,
            ),
            (
                "assets/minecraft/texts/splashes.txt",
                b"Hello\nMinecraft!\n",
            ),
            ("assets/minecraft/lang/zh_cn.json", lang),
            ("net/minecraft/Main.class", b"class-bytes"),
        ],
    );

    let snap = load_menu_snapshot(&jar).unwrap();
    assert_eq!(
        snap.entries.len(),
        5,
        "应识别 5 个主界面相关条目: {:?}",
        snap.entries
    );
    assert!(snap.splash.as_deref().unwrap().contains("Minecraft!"));
    assert_eq!(snap.langs.len(), 1);
    assert_eq!(snap.langs[0].lang_code, "zh_cn");
    // 暴露全部文字键（含按钮名称、物品名），按字母排序
    let keys: Vec<&str> = snap.langs[0].items.iter().map(|i| i.key.as_str()).collect();
    assert_eq!(keys, vec!["item.stick", "menu.quit", "menu.singleplayer"]);

    // 替换 Logo
    let mut new_png = fake_png.clone();
    new_png.extend_from_slice(b"EXTRA");
    let outcome = write_entries(
        &jar,
        &[EntryReplacement {
            name: "assets/minecraft/textures/gui/title/minecraft.png".to_string(),
            data: new_png.clone(),
        }],
        true,
    )
    .unwrap();
    assert_eq!(outcome.replaced.len(), 1);
    assert!(outcome.backup_path.as_ref().unwrap().is_file());
    assert_eq!(
        read_entry(&jar, "assets/minecraft/textures/gui/title/minecraft.png").unwrap(),
        new_png
    );
    // 未替换的条目保持原样
    assert_eq!(
        read_entry(&jar, "net/minecraft/Main.class").unwrap(),
        b"class-bytes".to_vec()
    );

    // 原始副本已保存，可单条目还原
    let snap2 = load_menu_snapshot(&jar).unwrap();
    let logo = snap2
        .entries
        .iter()
        .find(|e| e.kind == MenuEntryKind::Logo)
        .unwrap();
    assert!(logo.has_original);
    let orig = mc_cleaner::jar_editor::load_original(&jar, &logo.name).unwrap();
    assert_eq!(orig, fake_png);

    // 语言文字：可改任意已存在的键（含按钮名称），未知键不会凭空写入
    let rep = build_lang_replacement(
        &jar,
        "assets/minecraft/lang/zh_cn.json",
        &[
            ("menu.quit".to_string(), "退出".to_string()),
            ("menu.singleplayer".to_string(), "单人模式".to_string()),
            ("not.exist.key".to_string(), "不应写入".to_string()),
        ],
    )
    .unwrap();
    write_entries(&jar, &[rep], false).unwrap();
    let lang_after =
        String::from_utf8(read_entry(&jar, "assets/minecraft/lang/zh_cn.json").unwrap()).unwrap();
    let v: serde_json::Value = serde_json::from_str(&lang_after).unwrap();
    assert_eq!(v["menu.quit"], "退出");
    assert_eq!(v["menu.singleplayer"], "单人模式");
    assert_eq!(v["item.stick"], "木棍", "未修改的键应保持原值");
    assert!(v.get("not.exist.key").is_none(), "不存在的键不应被写入");

    // 从备份整体还原
    let bak = restore_from_backup(&jar).unwrap();
    assert!(bak.is_file());
    assert_eq!(
        read_entry(&jar, "assets/minecraft/textures/gui/title/minecraft.png").unwrap(),
        fake_png
    );
}

// ===================== 无存档 / 风险内容 =====================

fn config_paths(
    root: &Path,
    saves: Option<std::path::PathBuf>,
    mods: Option<std::path::PathBuf>,
) -> McPaths {
    McPaths {
        instance_dir: root.to_path_buf(),
        mc_root: root.to_path_buf(),
        assets_dir: None,
        saves_dir: saves,
        mods_dir: mods,
        config_dir: Some(root.join("config")),
        resourcepacks_dir: None,
        is_version_isolated: false,
        version_name: None,
    }
}

#[test]
fn test_no_saves_flags_all_per_save_data() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let saves_dir = root.join("saves");
    let mods_dir = root.join("mods");
    let config_dir = root.join("config");
    fs::create_dir_all(&saves_dir).unwrap(); // 存在但一个存档都没有
    fs::create_dir_all(&mods_dir).unwrap();

    let jm_sp = config_dir.join("journeymap").join("data").join("sp");
    fs::create_dir_all(jm_sp.join("OldWorld")).unwrap();
    fs::write(jm_sp.join("OldWorld").join("map.dat"), b"12345").unwrap();
    fs::create_dir_all(jm_sp.join("AnotherWorld")).unwrap();

    let paths = config_paths(root, Some(saves_dir), Some(mods_dir));
    let opts = CleanOptions::default();
    let (items, saves, _mods, warnings) = scan_configs(&paths, &opts);

    assert!(saves.is_empty());
    assert!(warnings.iter().any(|w| w.contains("没有任何存档")));

    let save_items: Vec<&ScanItem> = items
        .iter()
        .filter(|i| i.category == CategoryType::ConfigSave)
        .collect();
    let names: HashSet<String> = save_items
        .iter()
        .map(|i| i.path.file_name().unwrap().to_string_lossy().to_string())
        .collect();
    assert_eq!(
        names,
        ["OldWorld", "AnotherWorld"]
            .into_iter()
            .map(String::from)
            .collect()
    );
    assert!(save_items.iter().all(|i| i.checked), "无存档时应默认勾选");
    assert!(save_items
        .iter()
        .all(|i| i.sub_category == "无存档时的存档数据残留"));
}

#[test]
fn test_missing_saves_dir_becomes_risk() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let mods_dir = root.join("mods");
    fs::create_dir_all(&mods_dir).unwrap();

    let jm_sp = root
        .join("config")
        .join("journeymap")
        .join("data")
        .join("sp");
    fs::create_dir_all(jm_sp.join("SomeWorld")).unwrap();
    fs::write(jm_sp.join("SomeWorld").join("map.dat"), b"1").unwrap();

    let paths = config_paths(root, None, Some(mods_dir));
    let opts = CleanOptions::default();
    let (items, _saves, _mods, warnings) = scan_configs(&paths, &opts);

    assert!(warnings.iter().any(|w| w.contains("未找到 saves/ 目录")));

    let risk: Vec<&ScanItem> = items
        .iter()
        .filter(|i| i.category == CategoryType::ConfigRisk)
        .collect();
    assert!(
        risk.iter().any(|i| i.path.ends_with("SomeWorld")),
        "saves/ 缺失时应列为风险内容: {:?}",
        items
    );
    assert!(risk.iter().all(|i| !i.checked), "风险内容默认不勾选");
    assert!(
        !items.iter().any(|i| i.category == CategoryType::ConfigSave),
        "saves/ 缺失时不应自动判定为可删残留"
    );
}

#[test]
fn test_config_risk_items_need_manual_check() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let saves_dir = root.join("saves");
    let mods_dir = root.join("mods");
    let config_dir = root.join("config");
    fs::create_dir_all(saves_dir.join("My World")).unwrap();
    fs::create_dir_all(&mods_dir).unwrap();
    fs::create_dir_all(&config_dir).unwrap();

    create_mock_jar(
        &mods_dir.join("journeymap-1.20.1.jar"),
        &[(
            "fabric.mod.json",
            br#"{"id":"journeymap","name":"JourneyMap"}"#,
        )],
    );
    create_mock_jar(
        &mods_dir.join("jei.jar"),
        &[(
            "fabric.mod.json",
            br#"{"id":"jei","name":"Just Enough Items"}"#,
        )],
    );

    // 已安装模组的配置：不应被列为任何清理项
    fs::create_dir_all(config_dir.join("jei").join("world_presets")).unwrap();
    fs::write(
        config_dir.join("jei").join("world_presets").join("a.json"),
        "{}",
    )
    .unwrap();

    // 1) 疑似存档数据
    fs::create_dir_all(config_dir.join("backup_data")).unwrap();
    fs::write(config_dir.join("backup_data").join("level.dat"), b"world").unwrap();

    // 2) 与现存存档 "My World" 名称近似
    fs::create_dir_all(config_dir.join("MyWorld")).unwrap();
    fs::write(config_dir.join("MyWorld").join("data.json"), "{}").unwrap();

    // 3) 与已安装模组弱匹配
    fs::create_dir_all(config_dir.join("old_journeymap_data")).unwrap();
    fs::write(config_dir.join("old_journeymap_data").join("x.json"), "{}").unwrap();

    // 4) 大体积未知数据（> 20 MB）
    fs::create_dir_all(config_dir.join("mystery_blob")).unwrap();
    fs::write(
        config_dir.join("mystery_blob").join("blob.bin"),
        vec![0u8; 21 * 1024 * 1024],
    )
    .unwrap();

    // 5) 明确无主的已卸载模组配置：仍自动勾选
    fs::write(config_dir.join("removed_mod.toml"), "unused=1").unwrap();

    let paths = config_paths(root, Some(saves_dir), Some(mods_dir));
    let opts = CleanOptions::default();
    let (items, _saves, _mods, _warnings) = scan_configs(&paths, &opts);

    let risk_names: HashSet<String> = items
        .iter()
        .filter(|i| i.category == CategoryType::ConfigRisk)
        .map(|i| i.path.file_name().unwrap().to_string_lossy().to_string())
        .collect();
    for expect in [
        "backup_data",
        "MyWorld",
        "old_journeymap_data",
        "mystery_blob",
    ] {
        assert!(
            risk_names.contains(expect),
            "应识别为风险内容: {expect} ({risk_names:?})"
        );
    }
    assert!(!risk_names.contains("jei"), "已安装模组配置不应列为风险");

    // 风险内容一律默认不勾选
    assert!(
        items
            .iter()
            .filter(|i| i.category == CategoryType::ConfigRisk)
            .all(|i| !i.checked),
        "风险内容必须手动勾选"
    );

    // 明确无主的模组残留仍自动勾选，且风险条目不会混进自动删除项
    let mod_names: HashSet<String> = items
        .iter()
        .filter(|i| i.category == CategoryType::ConfigMod)
        .map(|i| i.path.file_name().unwrap().to_string_lossy().to_string())
        .collect();
    assert!(mod_names.contains("removed_mod.toml"));
    assert!(!mod_names.contains("old_journeymap_data"));
    assert!(!mod_names.contains("backup_data"));
    assert!(!mod_names.contains("MyWorld"));
    assert!(items
        .iter()
        .filter(|i| i.category == CategoryType::ConfigMod)
        .all(|i| i.checked));
}

#[test]
fn test_asset_scan_rejects_invalid_hash_paths() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let assets = root.join("assets");
    fs::create_dir_all(assets.join("indexes")).unwrap();
    fs::create_dir_all(assets.join("objects")).unwrap();

    // 旧逻辑会把该 Hash 拼成 objects 之外的路径，不能允许其进入待删除列表。
    let outside = root.join("outside.txt");
    fs::write(&outside, b"do-not-delete").unwrap();
    let index = serde_json::json!({
        "objects": {
            "minecraft/lang/fr_fr.json": {"hash": "../outside.txt", "size": 13}
        }
    });
    fs::write(assets.join("indexes").join("bad.json"), index.to_string()).unwrap();

    let paths = McPaths {
        instance_dir: root.to_path_buf(),
        mc_root: root.to_path_buf(),
        assets_dir: Some(assets),
        saves_dir: None,
        mods_dir: None,
        config_dir: None,
        resourcepacks_dir: None,
        is_version_isolated: false,
        version_name: None,
    };
    let (items, _, _) = scan_assets(&paths, &CleanOptions::default());
    assert!(items.is_empty(), "异常 Hash 不应生成清理项");
    assert_eq!(fs::read(outside).unwrap(), b"do-not-delete");
}

#[test]
fn test_delete_deduplicates_nested_paths_and_reports_missing() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let dir = root.join("config").join("old-mod");
    fs::create_dir_all(&dir).unwrap();
    let child = dir.join("old.toml");
    fs::write(&child, b"12345").unwrap();
    let missing = root.join("config").join("missing.toml");

    let make_item = |path: std::path::PathBuf, is_dir: bool, size: u64| ScanItem {
        path,
        category: CategoryType::ConfigMod,
        sub_category: "test".to_string(),
        size,
        reason: "test".to_string(),
        relative_label: String::new(),
        checked: true,
        is_dir,
        file_count: 1,
        meta: BTreeMap::new(),
    };
    let items = vec![
        make_item(child, false, 5),
        make_item(dir.clone(), true, 5),
        make_item(dir.clone(), true, 5),
        make_item(missing.clone(), false, 999),
    ];

    let summary = delete_items::<fn(usize, usize, &str)>(&items, true, false, 64, None);
    assert_eq!(summary.deleted_count, 1, "父目录及重复子项只能计算一次");
    assert_eq!(summary.freed_bytes, 5);
    assert_eq!(summary.failed.len(), 1);
    assert_eq!(summary.failed[0].0, missing);
    assert!(!dir.exists());
}

#[test]
fn test_jar_optimize_keeps_last_duplicate_entry() {
    use mc_cleaner::jar_optimizer::{optimize_jar, JarOptimizeOptions};
    use std::io::Read;

    let tmp = TempDir::new().unwrap();
    let jar = tmp.path().join("duplicate.jar");
    let large = vec![b'A'; 200_000];
    create_stored_jar(
        &jar,
        &[
            ("duplicate.txt", b"first"),
            ("large-class.bin", &large),
            ("DUPLICATE.TXT", b"last"),
        ],
    );

    let result =
        optimize_jar::<fn(usize, usize, &str)>(&jar, &JarOptimizeOptions::default(), None).unwrap();
    assert_eq!(result.removed_duplicates, 1);
    assert!(!result.skipped);

    let mut archive = ZipArchive::new(File::open(&jar).unwrap()).unwrap();
    assert_eq!(archive.len(), 2);
    let mut content = String::new();
    archive
        .by_name("DUPLICATE.TXT")
        .unwrap()
        .read_to_string(&mut content)
        .unwrap();
    assert_eq!(content, "last");
}

// ===================== 精准识别增强测试 =====================

#[test]
fn test_mod_inspector_provides_lenient_json_manifest_and_tags() {
    use mc_cleaner::mod_inspector::{inspect_mods_dir, strip_jar_version};

    assert_eq!(
        strip_jar_version("[1.12.2]DamageIndicatorsMod-3.5.1"),
        "DamageIndicatorsMod"
    );
    assert_eq!(strip_jar_version("(1.20.1)MyMod-1.2.0-forge"), "MyMod");

    let tmp = TempDir::new().unwrap();
    let mods = tmp.path().join("mods");
    fs::create_dir_all(&mods).unwrap();

    // 1) Fabric provides 别名
    create_mock_jar(
        &mods.join("embeddium-0.3.jar"),
        &[(
            "fabric.mod.json",
            br#"{"id":"embeddium","name":"Embeddium","provides":["sodium","rubidium"]}"#,
        )],
    );

    // 2) 含 BOM、注释、裸换行与尾逗号的旧版 mcmod.info
    let dirty_mcmod = "\u{feff}// comment\n[{\"modid\":\"thaumcraft\",\"name\":\"Thaumcraft\",\n\"description\":\"Line1\nLine2\",}]\n";
    create_mock_jar(
        &mods.join("Thaumcraft-1.12.2.jar"),
        &[("mcmod.info", dirty_mcmod.as_bytes())],
    );

    // 3) 大小写不同的 META-INF/MODS.TOML
    create_mock_jar(
        &mods.join("custom-1.20.1.jar"),
        &[(
            "meta-inf/MODS.TOML",
            b"[[mods]]\nmodId=\"custom_mod\"\ndisplayName=\"Custom Mod (Forge)\"\n",
        )],
    );

    // 4) 仅含 MANIFEST.MF 的核心库
    create_mock_jar(
        &mods.join("core-lib-1.0.jar"),
        &[(
            "META-INF/MANIFEST.MF",
            b"Manifest-Version: 1.0\nAutomatic-Module-Name: com.example.corelib\nImplementation-Title: CoreLib\n",
        )],
    );

    let (found, warnings) = inspect_mods_dir(&mods, true);
    assert!(warnings.is_empty());

    let embeddium = found.iter().find(|m| m.mod_id == "embeddium").unwrap();
    assert!(embeddium.aliases.contains(&"sodium".to_string()));
    assert!(found.iter().any(|m| m.mod_id == "thaumcraft"));
    assert!(found.iter().any(|m| m.mod_id == "custom_mod"));
    assert!(found
        .iter()
        .any(|m| m.mod_id == "corelib" && m.loader == "Manifest"));
}

#[test]
fn test_config_precision_generic_save_near_save_and_addon_risk() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let saves_dir = root.join("saves");
    let mods_dir = root.join("mods");
    let config_dir = root.join("config");
    fs::create_dir_all(saves_dir.join("world")).unwrap();
    fs::create_dir_all(saves_dir.join("My World")).unwrap();
    fs::create_dir_all(&mods_dir).unwrap();
    fs::create_dir_all(&config_dir).unwrap();

    create_mock_jar(
        &mods_dir.join("create-1.20.1.jar"),
        &[("fabric.mod.json", br#"{"id":"create","name":"Create"}"#)],
    );
    create_mock_jar(
        &mods_dir.join("embeddium-0.3.jar"),
        &[(
            "fabric.mod.json",
            br#"{"id":"embeddium","name":"Embeddium","provides":["sodium"]}"#,
        )],
    );
    create_mock_jar(
        &mods_dir.join("emi-1.1.jar"),
        &[("fabric.mod.json", br#"{"id":"emi","name":"EMI"}"#)],
    );
    create_mock_jar(
        &mods_dir.join("biomesoplenty.jar"),
        &[(
            "fabric.mod.json",
            br#"{"id":"biomesoplenty","name":"Biomes O' Plenty"}"#,
        )],
    );

    // provides 保护：sodium-options.json 属于 embeddium，不得误删
    fs::write(config_dir.join("sodium-options.json"), "{}").unwrap();

    // 已安装 create，但卸载了扩展 create_enchantment_industry：不能再被 create 前缀静默吞掉，应进入 Risk
    fs::write(config_dir.join("create_enchantment_industry.toml"), "x=1").unwrap();

    // emi 为 3 字符：emi_extra_data 进 Risk，而 chemistry.toml 不含独立词段 emi，应判为 ConfigMod
    fs::create_dir_all(config_dir.join("emi_extra_data")).unwrap();
    fs::write(config_dir.join("emi_extra_data").join("a.json"), "{}").unwrap();
    fs::write(config_dir.join("chemistry.toml"), "x=1").unwrap();

    // 现存存档叫 "world"，但 config/biomesoplenty/world 与 nether 是普通模组子目录，绝不能误判为 ConfigSave
    fs::create_dir_all(config_dir.join("biomesoplenty").join("world")).unwrap();
    fs::create_dir_all(config_dir.join("biomesoplenty").join("nether")).unwrap();

    // 存档容器内存在与 "My World" 同名近似的 "My_World"：应进 Risk，不得默认勾选为 ConfigSave
    let jm_sp = config_dir.join("journeymap").join("data").join("sp");
    fs::create_dir_all(jm_sp.join("My_World")).unwrap();
    fs::create_dir_all(jm_sp.join("GoneWorld")).unwrap();

    let paths = config_paths(root, Some(saves_dir), Some(mods_dir));
    let (items, _saves, _mods, _warnings) = scan_configs(&paths, &CleanOptions::default());

    let save_names: HashSet<String> = items
        .iter()
        .filter(|i| i.category == CategoryType::ConfigSave)
        .map(|i| i.path.file_name().unwrap().to_string_lossy().to_string())
        .collect();
    let mod_names: HashSet<String> = items
        .iter()
        .filter(|i| i.category == CategoryType::ConfigMod)
        .map(|i| i.path.file_name().unwrap().to_string_lossy().to_string())
        .collect();
    let risk_names: HashSet<String> = items
        .iter()
        .filter(|i| i.category == CategoryType::ConfigRisk)
        .map(|i| i.path.file_name().unwrap().to_string_lossy().to_string())
        .collect();

    assert!(!items
        .iter()
        .any(|i| i.path.ends_with("sodium-options.json")));
    assert!(!save_names.contains("nether"), "通用子目录 world 不应引发同级误删");
    assert!(!save_names.contains("My_World"), "近似存档名不应自动勾选删除");
    assert!(save_names.contains("GoneWorld"));
    assert!(risk_names.contains("My_World"));
    assert!(risk_names.contains("create_enchantment_industry.toml"));
    assert!(risk_names.contains("emi_extra_data"));
    assert!(mod_names.contains("chemistry.toml"));
}

#[test]
fn test_assets_legacy_paths_selection_isolation_and_prism_traces() {
    use mc_cleaner::jar_editor::{classify_entry, MenuEntryKind};
    use mc_cleaner::scanner::{run_scan, ScanSelection};

    // 1.20.5+ 主界面背景识别
    assert_eq!(
        classify_entry("assets/minecraft/textures/gui/menu_background.png"),
        Some(MenuEntryKind::Background)
    );

    let tmp = TempDir::new().unwrap();
    let prism_root = tmp.path().join("PrismLauncher");
    let prism_assets = prism_root.join("assets");
    fs::create_dir_all(prism_assets.join("indexes")).unwrap();
    fs::create_dir_all(prism_assets.join("objects")).unwrap();

    let h_zh = format!("11{}", "a".repeat(38));
    let h_fr = format!("22{}", "b".repeat(38));
    let h_legacy_music = format!("33{}", "c".repeat(38));
    let h_shared_empty = "da39a3ee5e6b4b0d3255bfef95601890afd80709".to_string();

    write_obj(&prism_assets, &h_zh, b"zh");
    write_obj(&prism_assets, &h_fr, b"fr");
    write_obj(&prism_assets, &h_legacy_music, b"ogg");
    write_obj(&prism_assets, &h_shared_empty, b"");

    let legacy_index = serde_json::json!({
        "objects": {
            "lang/zh_CN.lang": {"hash": h_zh, "size": 2},
            "lang/fr_FR.lang": {"hash": h_fr, "size": 2},
            "lang/de_DE.lang": {"hash": h_shared_empty, "size": 0},
            "sound3/music/calm1.ogg": {"hash": h_legacy_music, "size": 3},
            "minecraft/sounds/ambient/empty.ogg": {"hash": h_shared_empty, "size": 0}
        }
    });
    fs::write(
        prism_assets.join("indexes").join("legacy.json"),
        legacy_index.to_string(),
    )
    .unwrap();

    let inst_dir = prism_root.join("instances").join("Pack1");
    let inst_mc = inst_dir.join(".minecraft");
    fs::create_dir_all(inst_mc.join("logs")).unwrap();
    let resolved = resolve_mc_paths(&inst_dir, None, None);
    assert_eq!(
        resolved.assets_dir.as_ref().unwrap(),
        &fs::canonicalize(&prism_assets).unwrap()
    );

    // 仅开启语言清理、关闭音频清理时，与音频共享 Hash 的空文件必须受到保护
    let opts = CleanOptions {
        keep_languages: ["zh-cn".to_string()].into_iter().collect(),
        ..CleanOptions::default()
    };
    let scan = run_scan(
        &inst_dir,
        &opts,
        None,
        None,
        ScanSelection {
            languages: true,
            audio: false,
            configs: false,
            traces: false,
            libraries: false,
            java: false,
        },
    );
    let hashes: HashSet<String> = scan
        .items
        .iter()
        .filter_map(|i| i.meta.get("hash").cloned())
        .collect();
    assert!(hashes.contains(&h_fr), "应识别旧版 lang/fr_FR.lang");
    assert!(!hashes.contains(&h_zh), "zh-cn 应规范化保护 zh_CN");
    assert!(!hashes.contains(&h_shared_empty), "音频未启用时共享 Hash 应受保护");

    // 版本隔离痕迹扫描不应混入根目录日志
    let mc_iso = tmp.path().join(".minecraft");
    fs::create_dir_all(mc_iso.join("logs")).unwrap();
    fs::write(mc_iso.join("logs").join("root.log"), b"root").unwrap();
    let ver = mc_iso.join("versions").join("1.20.1");
    fs::create_dir_all(ver.join("logs")).unwrap();
    fs::write(ver.join("logs").join("ver.log"), b"ver").unwrap();
    fs::write(ver.join("hs_err_pid1.mdmp"), b"dump").unwrap();
    let iso_paths = resolve_mc_paths(&mc_iso, Some("1.20.1"), None);
    let (trace_items, _) = mc_cleaner::traces_scanner::scan_traces(&iso_paths, &CleanOptions::default());
    assert!(trace_items.iter().any(|i| i.path.ends_with("hs_err_pid1.mdmp")));
    assert!(trace_items.iter().all(|i| i.path.starts_with(&iso_paths.instance_dir)));
}

#[test]
fn test_launch_script_bypasses_launcher_and_resolves_inheritance() {
    use mc_cleaner::launch_script::{build_command, build_plan, offline_uuid, LaunchOptions};

    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join(".minecraft");
    let versions = root.join("versions");
    let libs = root.join("libraries");
    fs::create_dir_all(versions.join("1.20.1")).unwrap();
    fs::create_dir_all(versions.join("fabric-loader-0.16.0-1.20.1")).unwrap();
    fs::create_dir_all(root.join("assets").join("indexes")).unwrap();
    fs::write(versions.join("1.20.1").join("1.20.1.jar"), b"vanilla").unwrap();

    // 依赖库：普通库 + windows natives + 仅 macOS 的库（应被规则排除）
    let lwjgl = libs.join("org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1.jar");
    create_mock_jar(&lwjgl, &[("org/lwjgl/Stub.class", b"stub")]);
    let lwjgl_native = libs.join("org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1-natives-windows.jar");
    create_mock_jar(
        &lwjgl_native,
        &[
            ("lwjgl.dll", b"dll"),
            ("META-INF/MANIFEST.MF", b"manifest"),
        ],
    );
    let osx_only = libs.join("com/mojang/osx-only/1.0/osx-only-1.0.jar");
    create_mock_jar(&osx_only, &[("osx.txt", b"osx")]);
    let loader = libs.join("net/fabricmc/fabric-loader/0.16.0/fabric-loader-0.16.0.jar");
    create_mock_jar(&loader, &[("net/fabricmc/Loader.class", b"loader")]);

    let vanilla = serde_json::json!({
        "id": "1.20.1",
        "type": "release",
        "mainClass": "net.minecraft.client.main.Main",
        "assetIndex": { "id": "5" },
        "javaVersion": { "majorVersion": 17 },
        "libraries": [
            { "name": "org.lwjgl:lwjgl:3.3.1",
              "downloads": { "artifact": { "path": "org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1.jar" } } },
            { "name": "org.lwjgl:lwjgl:3.3.1:natives-windows",
              "downloads": { "artifact": { "path": "org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1-natives-windows.jar" } } },
            { "name": "com.mojang:osx-only:1.0",
              "rules": [ { "os": { "name": "osx" }, "action": "allow" } ],
              "downloads": { "artifact": { "path": "com/mojang/osx-only/1.0/osx-only-1.0.jar" } } }
        ],
        "arguments": {
            "jvm": [
                "-Djava.library.path=${natives_directory}",
                "-cp", "${classpath}",
                "-Dminecraft.launcher.branding=${launcher_name}"
            ],
            "game": [
                "--username", "${auth_player_name}",
                "--version", "${version_name}",
                "--gameDir", "${game_directory}",
                "--assetsDir", "${assets_root}",
                "--assetIndex", "${assets_index_name}",
                "--uuid", "${auth_uuid}",
                "--accessToken", "${auth_access_token}",
                "--userType", "${user_type}",
                { "rules": [ { "features": { "is_demo_user": true }, "action": "allow" } ],
                  "value": "--demo" }
            ]
        }
    });
    fs::write(
        versions.join("1.20.1").join("1.20.1.json"),
        serde_json::to_vec(&vanilla).unwrap(),
    )
    .unwrap();

    let fabric = serde_json::json!({
        "id": "fabric-loader-0.16.0-1.20.1",
        "inheritsFrom": "1.20.1",
        "mainClass": "net.fabricmc.loader.impl.launch.knot.KnotClient",
        "libraries": [
            { "name": "net.fabricmc:fabric-loader:0.16.0",
              "downloads": { "artifact": { "path": "net/fabricmc/fabric-loader/0.16.0/fabric-loader-0.16.0.jar" } } }
        ],
        "arguments": { "jvm": ["-DFabricMcEmu=net.minecraft.client.main.Main"], "game": [] }
    });
    fs::write(
        versions
            .join("fabric-loader-0.16.0-1.20.1")
            .join("fabric-loader-0.16.0-1.20.1.json"),
        serde_json::to_vec(&fabric).unwrap(),
    )
    .unwrap();

    let paths = resolve_mc_paths(&root, Some("fabric-loader-0.16.0-1.20.1"), None);
    let opts = LaunchOptions {
        username: "Tester".to_string(),
        max_memory: "4G".to_string(),
        ..LaunchOptions::default()
    };

    let plan = build_plan(&paths, "fabric-loader-0.16.0-1.20.1", &opts).unwrap();

    // 继承链：主类取子版本，本体 JAR 取父版本
    assert_eq!(plan.main_class, "net.fabricmc.loader.impl.launch.knot.KnotClient");
    assert_eq!(plan.required_java, Some(17));
    assert!(plan.classpath.iter().any(|p| p.ends_with("1.20.1.jar")));
    assert!(plan
        .classpath
        .iter()
        .any(|p| p.ends_with("fabric-loader-0.16.0.jar")));
    assert!(!plan.classpath.iter().any(|p| p.ends_with("osx-only-1.0.jar")));
    assert!(plan.missing_libraries.is_empty());

    // natives 解压，且 META-INF 被跳过
    let natives_dir = tmp.path().join("natives");
    let n = mc_cleaner::launch_script::extract_native_jars(&plan.native_jars, &natives_dir).unwrap();
    assert!(n >= 1);
    assert!(natives_dir.join("lwjgl.dll").is_file());
    assert!(!natives_dir.join("MANIFEST.MF").exists());

    // 启动命令：占位符全部替换、离线账号、不经过启动器、不落地任何脚本
    let cmd = build_command(&plan, &opts, Some(&natives_dir));
    let text = cmd.args.join(" ");
    assert!(!text.contains("${"), "不应残留未替换的占位符");
    assert!(text.contains("KnotClient"));
    assert!(text.contains("-Xmx4G"));
    assert!(text.contains("--username Tester"));
    assert!(text.contains(&offline_uuid("Tester")));
    assert!(text.contains("--userType legacy"));
    assert!(text.contains("--accessToken 0"));
    assert!(!text.contains("--demo"), "demo 特性未启用，不应注入 --demo");
    assert!(!cmd
        .args
        .iter()
        .any(|a| a == "-cp" || a.contains("${classpath}")));
    assert!(cmd.classpath.contains("1.20.1.jar"));
}

#[test]
fn test_libraries_scanner_flags_only_unreferenced_files() {
    use mc_cleaner::libraries_scanner::scan_libraries;

    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join(".minecraft");
    let versions = root.join("versions");
    let libs = root.join("libraries");

    fs::create_dir_all(versions.join("1.20.1")).unwrap();
    fs::write(versions.join("1.20.1").join("1.20.1.jar"), b"vanilla").unwrap();
    let json = serde_json::json!({
        "id": "1.20.1",
        "mainClass": "net.minecraft.client.main.Main",
        "libraries": [
            { "name": "org.lwjgl:lwjgl:3.3.1",
              "downloads": { "artifact": { "path": "org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1.jar" } } }
        ]
    });
    fs::write(
        versions.join("1.20.1").join("1.20.1.json"),
        serde_json::to_vec(&json).unwrap(),
    )
    .unwrap();

    // 被引用的库（保留）
    let used_dir = libs.join("org/lwjgl/lwjgl/3.3.1");
    fs::create_dir_all(&used_dir).unwrap();
    fs::write(used_dir.join("lwjgl-3.3.1.jar"), b"used").unwrap();
    fs::write(used_dir.join("lwjgl-3.3.1.pom"), b"pom").unwrap();
    fs::write(used_dir.join("lwjgl-3.3.1.jar.part"), b"partial").unwrap();

    // 完全未被引用的旧版本目录（整目录无用）
    let orphan_dir = libs.join("org/lwjgl/lwjgl/3.2.0");
    fs::create_dir_all(&orphan_dir).unwrap();
    fs::write(orphan_dir.join("lwjgl-3.2.0.jar"), b"orphan").unwrap();
    fs::write(orphan_dir.join("lwjgl-3.2.0-natives-windows.jar"), b"orphan").unwrap();

    let paths = resolve_mc_paths(&root, None, None);
    let (items, warnings) = scan_libraries(
        &paths,
        &mc_cleaner::libraries_scanner::default_protected_prefixes(),
    );
    assert!(warnings.is_empty(), "不应有警告：{warnings:?}");

    // 整目录未被引用 -> 一个目录条目
    let dir_item = items
        .iter()
        .find(|i| i.is_dir && i.relative_label == "libraries/org/lwjgl/lwjgl/3.2.0")
        .expect("应识别未被引用的依赖目录");
    assert!(dir_item.checked, "未被引用的 JAR 目录应默认勾选");
    assert_eq!(dir_item.file_count, 2);

    // 被引用目录里的残留：.part 默认勾选，.pom 默认不勾选，.jar 不出现
    assert!(items.iter().any(|i| i.path.ends_with("lwjgl-3.3.1.jar.part") && i.checked));
    assert!(items.iter().any(|i| i.path.ends_with("lwjgl-3.3.1.pom") && !i.checked));
    assert!(!items.iter().any(|i| i.path.ends_with("lwjgl-3.3.1.jar")));
    assert!(items.iter().all(|i| i.category == CategoryType::Library));
}

#[test]
fn test_offline_readiness_detects_missing_library() {
    use mc_cleaner::launch_script::{build_plan, LaunchOptions};

    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join(".minecraft");
    let versions = root.join("versions");
    fs::create_dir_all(versions.join("1.20.1")).unwrap();
    fs::create_dir_all(root.join("assets").join("indexes")).unwrap();
    fs::write(versions.join("1.20.1").join("1.20.1.jar"), b"vanilla").unwrap();

    let json = serde_json::json!({
        "id": "1.20.1",
        "mainClass": "net.minecraft.client.main.Main",
        "assetIndex": { "id": "5" },
        "libraries": [
            { "name": "org.example:missing:1.0",
              "downloads": { "artifact": { "path": "org/example/missing/1.0/missing-1.0.jar" } } }
        ],
        "arguments": { "game": ["--username", "${auth_player_name}"] }
    });
    fs::write(
        versions.join("1.20.1").join("1.20.1.json"),
        serde_json::to_vec(&json).unwrap(),
    )
    .unwrap();

    let paths = resolve_mc_paths(&root, Some("1.20.1"), None);
    let plan = build_plan(&paths, "1.20.1", &LaunchOptions::default()).unwrap();

    assert!(!plan.offline_ready, "缺少依赖库时不应判定为可离线启动");
    assert_eq!(plan.missing_libraries.len(), 1);
    assert!(plan
        .offline_blockers
        .iter()
        .any(|b| b.contains("缺少 1 个依赖库")));
}

#[test]
fn test_menu_extended_kinds_credits_and_pack_meta() {
    use mc_cleaner::jar_editor::{
        build_pack_meta_replacement, classify_entry, common_key_label, is_text_entry,
        load_menu_snapshot, read_entry, write_entries, MenuEntryKind,
    };

    // 新增分类
    assert_eq!(
        classify_entry("pack.mcmeta"),
        Some(MenuEntryKind::PackMeta)
    );
    assert_eq!(
        classify_entry("assets/minecraft/textures/gui/widgets.png"),
        Some(MenuEntryKind::Widget)
    );
    assert_eq!(
        classify_entry("assets/minecraft/textures/gui/widgets/button.png"),
        Some(MenuEntryKind::Widget)
    );
    assert_eq!(
        classify_entry("assets/minecraft/icon.png"),
        Some(MenuEntryKind::Icon)
    );
    assert_eq!(
        classify_entry("assets/minecraft/textures/font/ascii.png"),
        Some(MenuEntryKind::Font)
    );
    assert_eq!(
        classify_entry("assets/minecraft/texts/credits.json"),
        Some(MenuEntryKind::Credits)
    );
    assert_eq!(
        classify_entry("assets/minecraft/textures/gui/title/mojangstudios.png"),
        Some(MenuEntryKind::Logo)
    );
    assert!(is_text_entry(MenuEntryKind::Credits));
    assert!(!is_text_entry(MenuEntryKind::Widget));
    assert_eq!(common_key_label("menu.singleplayer"), Some("按钮：单人游戏"));
    assert_eq!(common_key_label("no.such.key"), None);

    // 构造含 pack.mcmeta / credits / widgets 的 jar
    let tmp = TempDir::new().unwrap();
    let jar = tmp.path().join("1.20.1.jar");
    let mut fake_png = b"\x89PNG\r\n\x1a\n".to_vec();
    fake_png.extend_from_slice(&[0, 0, 0, 13]);
    fake_png.extend_from_slice(b"IHDR");
    fake_png.extend_from_slice(&256u32.to_be_bytes());
    fake_png.extend_from_slice(&256u32.to_be_bytes());
    fake_png.extend_from_slice(&[8, 6, 0, 0, 0]);
    fake_png.extend_from_slice(&[0u8; 64]);

    let credits = r#"{"section":"staff","title":"Staff","names":["Notch"]}"#;
    create_stored_jar(
        &jar,
        &[
            (
                "pack.mcmeta",
                r#"{"pack":{"pack_format":15,"description":"原版资源"}}"#.as_bytes(),
            ),
            ("assets/minecraft/textures/gui/widgets.png", &fake_png),
            ("assets/minecraft/icon.png", &fake_png),
            ("assets/minecraft/texts/credits.json", credits.as_bytes()),
            (
                "assets/minecraft/lang/zh_cn.json",
                r#"{"menu.singleplayer":"单人游戏"}"#.as_bytes(),
            ),
        ],
    );

    let snap = load_menu_snapshot(&jar).unwrap();
    assert_eq!(snap.pack_description.as_deref(), Some("原版资源"));
    assert!(snap.credits.as_ref().unwrap().1.contains("Notch"));
    assert!(snap
        .entries
        .iter()
        .any(|e| e.kind == MenuEntryKind::Widget));
    assert!(snap.entries.iter().any(|e| e.kind == MenuEntryKind::Icon));

    // 修改资源包描述：只改 description，pack_format 保留
    let rep = build_pack_meta_replacement(&jar, "我的整合包").unwrap();
    write_entries(&jar, &[rep], false).unwrap();
    let meta: serde_json::Value =
        serde_json::from_slice(&read_entry(&jar, "pack.mcmeta").unwrap()).unwrap();
    assert_eq!(meta["pack"]["description"], "我的整合包");
    assert_eq!(meta["pack"]["pack_format"], 15);
}

#[test]
fn test_trace_scan_covers_fabric_downloads_crash_reports_and_save_backups() {
    let tmp = TempDir::new().unwrap();
    let mc_root = tmp.path().join(".minecraft");
    let ver = mc_root.join("versions").join("1.20.1-Fabric");

    // 全局根目录存在 downloads/ 与 backups/
    fs::create_dir_all(mc_root.join("downloads")).unwrap();
    fs::write(mc_root.join("downloads").join("installer.jar"), b"dl-root").unwrap();
    fs::create_dir_all(mc_root.join("backups")).unwrap();
    fs::write(mc_root.join("backups").join("old-world.zip"), b"bak-root").unwrap();

    // 实例目录存在 .fabric / crash-reports / downloads / backups / simplebackups
    fs::create_dir_all(ver.join(".fabric").join("remappedJars")).unwrap();
    fs::write(
        ver.join(".fabric").join("remappedJars").join("mod.jar"),
        b"fabric-cache",
    )
    .unwrap();
    fs::create_dir_all(ver.join("crash-reports")).unwrap();
    fs::write(
        ver.join("crash-reports").join("crash-2026.txt"),
        b"crash-report",
    )
    .unwrap();
    fs::create_dir_all(ver.join("downloads")).unwrap();
    fs::write(ver.join("downloads").join("temp.zip"), b"dl-inst").unwrap();
    fs::create_dir_all(ver.join("backups")).unwrap();
    fs::write(ver.join("backups").join("world-1.zip"), b"bak-inst").unwrap();
    fs::create_dir_all(ver.join("simplebackups").join("MyWorld")).unwrap();
    fs::write(
        ver.join("simplebackups")
            .join("MyWorld")
            .join("2026-01-01.zip"),
        b"sbak",
    )
    .unwrap();

    // mods/.fabric 也应识别，mods/*.jar 不应误伤
    fs::create_dir_all(ver.join("mods").join(".fabric")).unwrap();
    fs::write(
        ver.join("mods").join(".fabric").join("cache.bin"),
        b"mods-fabric",
    )
    .unwrap();
    fs::write(ver.join("mods").join("fabric-api.jar"), b"mod-jar").unwrap();

    // saves/MyWorld 是真实存档，saves/backup 也包含 level.dat（真实存档名为 backup），绝不能误删
    fs::create_dir_all(ver.join("saves").join("MyWorld")).unwrap();
    fs::write(
        ver.join("saves").join("MyWorld").join("level.dat"),
        b"world-data",
    )
    .unwrap();
    fs::create_dir_all(ver.join("saves").join("backup")).unwrap();
    fs::write(
        ver.join("saves").join("backup").join("level.dat"),
        b"named-backup-world",
    )
    .unwrap();

    // saves/backups 无 level.dat（纯备份文件夹），应允许清理
    fs::create_dir_all(ver.join("saves").join("backups")).unwrap();
    fs::write(
        ver.join("saves").join("backups").join("MyWorld.zip"),
        b"save-zip",
    )
    .unwrap();

    let paths = resolve_mc_paths(&mc_root, Some("1.20.1-Fabric"), None);
    let opts = CleanOptions::default();
    let (items, warnings) = mc_cleaner::traces_scanner::scan_traces(&paths, &opts);
    assert!(warnings.is_empty());

    let find_by_label = |label: &str| {
        items
            .iter()
            .find(|i| i.relative_label == label)
            .unwrap_or_else(|| panic!("应扫描到 {label}，实际条目: {:?}", items))
    };

    assert!(find_by_label(".fabric").checked);
    assert!(find_by_label("mods/.fabric").checked);
    assert!(find_by_label("crash-reports").checked);
    assert!(find_by_label("downloads").checked);
    assert!(find_by_label("[全局根目录] downloads").checked);
    assert!(find_by_label("backups").checked);
    assert!(find_by_label("simplebackups").checked);
    assert!(find_by_label("saves/backups").checked);

    // 版本隔离模式下，全局根目录的存档备份必须默认不勾选
    assert!(!find_by_label("[全局根目录] backups").checked);

    // 真实存档绝不列入
    assert!(!items.iter().any(|i| i.path.ends_with("MyWorld")));
    assert!(!items
        .iter()
        .any(|i| i.path == ver.join("saves").join("backup")));
    assert!(!items.iter().any(|i| i.path.ends_with("fabric-api.jar")));

    // 关闭对应开关后不再扫描
    let off_opts = CleanOptions {
        trace_fabric_cache: false,
        trace_downloads: false,
        trace_save_backups: false,
        trace_crash_reports: false,
        ..CleanOptions::default()
    };
    let (off_items, _) = mc_cleaner::traces_scanner::scan_traces(&paths, &off_opts);
    assert!(off_items.is_empty());

    // 执行删除后，被勾选项删除，真实存档与未勾选的全局备份保持完好
    let summary = delete_items::<fn(usize, usize, &str)>(&items, true, true, 64, None);
    assert!(summary.failed.is_empty());
    assert!(!ver.join(".fabric").exists());
    assert!(!ver.join("crash-reports").exists());
    assert!(!ver.join("downloads").exists());
    assert!(!mc_root.join("downloads").exists());
    assert!(!ver.join("backups").exists());
    assert!(!ver.join("simplebackups").exists());
    assert!(!ver.join("saves").join("backups").exists());

    assert!(ver.join("saves").join("MyWorld").join("level.dat").is_file());
    assert!(ver.join("saves").join("backup").join("level.dat").is_file());
    assert!(ver.join("mods").join("fabric-api.jar").is_file());
    assert!(mc_root.join("backups").join("old-world.zip").is_file());
}

// ===================== 彻底查找与 Java 清理 =====================

#[test]
fn test_thorough_trace_and_nested_root_discovery() {
    let tmp = TempDir::new().unwrap();
    let pack_root = tmp.path().join("ModpackLauncher");
    let mc_root = pack_root.join("data").join(".minecraft");
    let ver = mc_root.join("versions").join("1.20.1-Quilt");
    fs::create_dir_all(ver.join("logs")).unwrap();
    fs::write(ver.join("logs").join("latest.log"), b"log").unwrap();
    fs::create_dir_all(ver.join("crash_reports")).unwrap();
    fs::write(ver.join("crash_reports").join("c.txt"), b"crash").unwrap();
    fs::create_dir_all(ver.join(".quilt")).unwrap();
    fs::write(ver.join(".quilt").join("remap.bin"), b"q").unwrap();
    fs::create_dir_all(ver.join("1.20.1-Quilt-natives-1700000000")).unwrap();
    fs::write(
        ver.join("1.20.1-Quilt-natives-1700000000").join("lwjgl.dll"),
        b"dll",
    )
    .unwrap();
    fs::write(mc_root.join("java_pid42.hprof"), b"heapdump").unwrap();
    fs::create_dir_all(mc_root.join("webcache2")).unwrap();
    fs::write(mc_root.join("webcache2").join("cache.dat"), b"web").unwrap();
    fs::create_dir_all(pack_root.join("data").join("PCL").join("Cache")).unwrap();
    fs::write(
        pack_root.join("data").join("PCL").join("Cache").join("tmp.bin"),
        b"pcl",
    )
    .unwrap();
    // 真实存档仍受保护
    fs::create_dir_all(ver.join("saves").join("RealWorld")).unwrap();
    fs::write(
        ver.join("saves").join("RealWorld").join("level.dat"),
        b"world",
    )
    .unwrap();

    // 从外层整合包根目录也可穿透定位到 data/.minecraft
    let paths = resolve_mc_paths(&pack_root, None, None);
    assert_eq!(paths.mc_root, fs::canonicalize(&mc_root).unwrap());
    assert_eq!(discover_versions(&pack_root), vec!["1.20.1-Quilt"]);

    let (items, _) = mc_cleaner::traces_scanner::scan_traces(&paths, &CleanOptions::default());
    let paths_set: HashSet<String> = items.iter().map(|i| i.relative_label.clone()).collect();
    assert!(paths_set.contains("versions/1.20.1-Quilt/logs"));
    assert!(paths_set.contains("versions/1.20.1-Quilt/crash_reports"));
    assert!(paths_set.contains("versions/1.20.1-Quilt/.quilt"));
    assert!(paths_set.contains("versions/1.20.1-Quilt/1.20.1-Quilt-natives-1700000000"));
    assert!(paths_set.contains("java_pid42.hprof"));
    assert!(paths_set.contains("webcache2"));
    assert!(paths_set.contains("PCL/Cache"));
    assert!(!items.iter().any(|i| i.path.ends_with("RealWorld")));
}

#[test]
fn test_run_scan_java_auto_and_manual_plus_launch_selection() {
    use mc_cleaner::launch_script::{build_plan, LaunchOptions};
    use mc_cleaner::scanner::{run_scan, ScanSelection};

    let tmp = TempDir::new().unwrap();
    let launcher_dir = tmp.path().join("Launcher");
    let mc_root = launcher_dir.join(".minecraft");
    let ver_dir = mc_root.join("versions").join("1.20.1");
    fs::create_dir_all(&ver_dir).unwrap();
    fs::write(ver_dir.join("1.20.1.jar"), b"jar").unwrap();
    fs::write(
        ver_dir.join("1.20.1.json"),
        serde_json::json!({
            "id": "1.20.1",
            "mainClass": "net.minecraft.client.main.Main",
            "javaVersion": { "majorVersion": 17 },
            "libraries": []
        })
        .to_string(),
    )
    .unwrap();

    let exe_name = if cfg!(windows) { "java.exe" } else { "java" };
    let make_jdk = |root: &Path, ver: &str| {
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::create_dir_all(root.join("lib")).unwrap();
        fs::create_dir_all(root.join("jmods")).unwrap();
        fs::write(root.join("bin").join(exe_name), b"java").unwrap();
        fs::write(root.join("bin").join("jvm.pdb"), b"pdb").unwrap();
        fs::write(root.join("lib").join("modules"), b"modules").unwrap();
        fs::write(root.join("lib").join("src.zip"), b"src").unwrap();
        fs::write(root.join("jmods").join("java.base.jmod"), b"jmod").unwrap();
        fs::write(root.join("release"), format!("JAVA_VERSION=\"{ver}\"\n")).unwrap();
    };

    // 游戏目录中有两个 Java（Java 8 和深层 runtime 的 Java 17）
    let j8 = launcher_dir.join("Java").join("jre8");
    let j17 = mc_root
        .join("runtime")
        .join("java-runtime-gamma")
        .join("windows-x64")
        .join("java-runtime-gamma");
    make_jdk(&j8, "1.8.0_412");
    make_jdk(&j17, "17.0.9");

    // 启动脚本应深度搜索并优先匹配版本要求的 Java 17
    let paths = resolve_mc_paths(&mc_root, Some("1.20.1"), None);
    let plan = build_plan(&paths, "1.20.1", &LaunchOptions::default()).unwrap();
    assert!(plan.java_command.contains("java-runtime-gamma"));

    // 统一扫描应同时搜出游戏目录与同级启动器目录的 Java 无用内容
    let scan = run_scan(
        &mc_root,
        &CleanOptions::default(),
        None,
        None,
        ScanSelection {
            languages: false,
            audio: false,
            configs: false,
            traces: false,
            libraries: false,
            java: true,
        },
    );
    let j8_canon = fs::canonicalize(&j8).unwrap();
    let j17_canon = fs::canonicalize(&j17).unwrap();
    assert!(scan.warnings.is_empty());
    assert!(scan.items.iter().all(|i| i.category == CategoryType::Java));
    assert!(scan
        .items
        .iter()
        .any(|i| i.path == j8_canon.join("lib").join("src.zip")));
    assert!(scan.items.iter().any(|i| i.path == j17_canon.join("jmods")));
    assert!(scan
        .items
        .iter()
        .any(|i| i.path == j17_canon.join("bin").join("jvm.pdb")));
    assert!(!scan.items.iter().any(|i| i.path.ends_with(exe_name)));
}

#[test]
fn test_traces_flag_debug_data_and_lang_json() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join(".minecraft");
    fs::create_dir_all(root.join("debug")).unwrap();
    fs::write(root.join("debug").join("dump.txt"), b"x").unwrap();
    fs::create_dir_all(root.join("data")).unwrap();
    fs::write(root.join("data").join("cache.bin"), b"y").unwrap();
    fs::write(root.join("lang.json"), b"{}").unwrap();
    fs::create_dir_all(root.join("crash-reports")).unwrap();
    fs::create_dir_all(root.join("downloads")).unwrap();
    fs::create_dir_all(root.join("saves").join("world")).unwrap();
    fs::write(root.join("saves").join("world").join("level.dat"), b"save").unwrap();

    let paths = resolve_mc_paths(&root, None, None);
    let (items, _) = mc_cleaner::traces_scanner::scan_traces(&paths, &CleanOptions::default());
    for name in ["debug", "data", "lang.json", "crash-reports", "downloads"] {
        assert!(
            items.iter().any(|i| i.path.ends_with(name) && i.checked),
            "应识别并默认勾选 {name}"
        );
    }
    assert!(
        !items.iter().any(|i| i.path.ends_with("level.dat")),
        "不应触碰存档"
    );

    // 关闭开关后不再列出
    let mut opts = CleanOptions::default();
    opts.trace_debug_dir = false;
    opts.trace_data_dir = false;
    opts.trace_lang_json = false;
    let (items, _) = mc_cleaner::traces_scanner::scan_traces(&paths, &opts);
    for name in ["debug", "data", "lang.json"] {
        assert!(!items.iter().any(|i| i.path.ends_with(name)), "不应列出 {name}");
    }
    assert!(items.iter().any(|i| i.path.ends_with("crash-reports")));
}

#[test]
fn test_pack_single_file_round_trip() {
    use mc_cleaner::packed_launcher;
    use mc_cleaner::packer;

    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("src").join(".minecraft");
    let versions = root.join("versions").join("1.20.1");
    fs::create_dir_all(&versions).unwrap();
    fs::write(versions.join("1.20.1.jar"), b"vanilla-jar").unwrap();
    let json = serde_json::json!({
        "id": "1.20.1",
        "mainClass": "net.minecraft.client.main.Main",
        "assetIndex": { "id": "5" },
        "libraries": [
            { "name": "org.example:lib:1.0",
              "downloads": { "artifact": { "path": "org/example/lib/1.0/lib-1.0.jar" } } }
        ]
    });
    fs::write(versions.join("1.20.1.json"), serde_json::to_vec(&json).unwrap()).unwrap();
    create_mock_jar(
        &root.join("libraries").join("org/example/lib/1.0/lib-1.0.jar"),
        &[("a.txt", b"a")],
    );
    create_mock_jar(
        &root.join("libraries").join("org/unused/1.0/unused-1.0.jar"),
        &[("b.txt", b"b")],
    );
    fs::create_dir_all(root.join("assets").join("indexes")).unwrap();
    fs::write(root.join("assets").join("indexes").join("5.json"), b"{}").unwrap();
    let obj = "0123456789abcdef0123456789abcdef01234567";
    write_obj(&root.join("assets"), obj, b"asset-object");
    fs::create_dir_all(root.join("java25").join("bin")).unwrap();
    fs::write(root.join("java25").join("bin").join("java.exe"), b"fake-java").unwrap();
    fs::create_dir_all(root.join("mods")).unwrap();
    fs::write(root.join("mods").join("mod.jar"), b"mod").unwrap();
    fs::write(root.join("options.txt"), b"fov:70").unwrap();
    // 空目录也要原样还原
    fs::create_dir_all(root.join("saves")).unwrap();
    fs::create_dir_all(root.join("screenshots")).unwrap();
    fs::create_dir_all(versions.join("logs")).unwrap();
    fs::write(versions.join("logs").join("latest.log"), b"log").unwrap();

    let inner = packer::build_plan(&root, &["1.20.1".to_string()], "1.20.1").unwrap();
    assert_eq!(inner.plan.default_version, "1.20.1");
    assert_eq!(inner.plan.data_dir, ".minecraft");
    assert!(!inner.plan.isolated);
    assert_eq!(inner.java_rel, "java25/bin/java.exe");
    let rels: Vec<&str> = inner.entries.iter().map(|(r, _)| r.as_str()).collect();
    assert!(rels.contains(&"versions/1.20.1/1.20.1.jar"));
    assert!(rels.contains(&"versions/1.20.1/1.20.1.json"));
    assert!(rels.contains(&"libraries/org/example/lib/1.0/lib-1.0.jar"));
    // 整个 .minecraft 原样镜像：没被引用的库、mods、options.txt 都照样带上
    assert!(rels.contains(&"libraries/org/unused/1.0/unused-1.0.jar"));
    assert!(rels.contains(&"mods/mod.jar"));
    assert!(rels.contains(&"options.txt"));
    assert!(rels.contains(&"java25/bin/java.exe"));
    // 只有会重新生成的运行痕迹不打包
    assert!(!rels.iter().any(|r| r.starts_with("versions/1.20.1/logs")));

    let out = tmp.path().join("out").join("Steve.exe");
    let mut calls = 0usize;
    let result = packer::pack(&inner, &out, &mut |_f, _t, _d, _tb, _n| {
        calls += 1;
    })
    .unwrap();
    assert!(out.is_file());
    assert!(result.size > 0);
    assert_eq!(calls, inner.entries.len());

    let payload = packed_launcher::read_payload(&out).expect("应能读出尾部负载");
    assert_eq!(payload.manifest.default_version, "1.20.1");
    assert_eq!(payload.manifest.versions, vec!["1.20.1".to_string()]);
    assert_eq!(payload.manifest.java, "java25/bin/java.exe");
    assert_eq!(payload.manifest.data_dir, ".minecraft");
    assert!(!payload.manifest.isolated);

    let data = tmp.path().join("out").join(&payload.manifest.data_dir);
    let mut last = (0u64, 0u64);
    packed_launcher::extract(&payload, &data, &mut |done, total, _n| {
        last = (done, total);
    })
    .unwrap();
    assert_eq!(last.1, inner.plan.total_bytes);
    assert_eq!(last.0, inner.plan.total_bytes);
    assert_eq!(
        fs::read(data.join("versions").join("1.20.1").join("1.20.1.jar")).unwrap(),
        b"vanilla-jar"
    );
    assert!(data.join("assets").join("indexes").join("5.json").is_file());
    assert!(data
        .join("assets")
        .join("objects")
        .join(&obj[..2])
        .join(obj)
        .is_file());
    assert_eq!(
        fs::read(data.join("java25").join("bin").join("java.exe")).unwrap(),
        b"fake-java"
    );
    // 原样还原：mods / options.txt / 空目录都在
    assert!(data.join("mods").join("mod.jar").is_file());
    assert!(data.join("options.txt").is_file());
    assert!(data.join("saves").is_dir());
    assert!(data.join("screenshots").is_dir());
    assert!(!data.join("versions").join("1.20.1").join("logs").exists());
    // 游戏目录里不留启动器自己的标记文件
    assert!(!data.join(".mcpack-ready").exists());
    assert!(data
        .join("libraries")
        .join("org/example/lib/1.0/lib-1.0.jar")
        .is_file());
}

/// 版本隔离目录当输入时：归档路径仍以 `.minecraft` 为根，文件位置一个都不搬。
#[test]
fn test_pack_isolated_instance_keeps_original_paths() {
    use mc_cleaner::packer;

    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("src").join(".minecraft");
    let ver = root.join("versions").join("1.20.1");
    fs::create_dir_all(&ver).unwrap();
    fs::write(ver.join("1.20.1.jar"), b"vanilla-jar").unwrap();
    let json = serde_json::json!({
        "id": "1.20.1",
        "mainClass": "net.minecraft.client.main.Main",
        "assetIndex": { "id": "5" },
        "libraries": [
            { "name": "org.example:lib:1.0",
              "downloads": { "artifact": { "path": "org/example/lib/1.0/lib-1.0.jar" } } }
        ]
    });
    fs::write(ver.join("1.20.1.json"), serde_json::to_vec(&json).unwrap()).unwrap();
    create_mock_jar(
        &root.join("libraries").join("org/example/lib/1.0/lib-1.0.jar"),
        &[("a.txt", b"a")],
    );
    fs::create_dir_all(root.join("assets").join("indexes")).unwrap();
    fs::write(root.join("assets").join("indexes").join("5.json"), b"{}").unwrap();
    let obj = "0123456789abcdef0123456789abcdef01234567";
    write_obj(&root.join("assets"), obj, b"asset-object");
    // 版本隔离：java25 和实例内容都在 versions/1.20.1 里
    fs::create_dir_all(ver.join("java25").join("bin")).unwrap();
    fs::write(ver.join("java25").join("bin").join("java.exe"), b"fake-java").unwrap();
    fs::create_dir_all(ver.join("mods")).unwrap();
    fs::write(ver.join("mods").join("mod.jar"), b"mod").unwrap();

    let inner = packer::build_plan(&ver, &["1.20.1".to_string()], "1.20.1").unwrap();
    assert_eq!(inner.plan.data_dir, ".minecraft");
    // 源目录是版本隔离实例：清单里要记下来，运行时同样按隔离启动
    assert!(inner.plan.isolated);
    assert!(packer::build_manifest(&inner).isolated);
    // java 留在原位置，不被搬到根目录
    assert_eq!(
        inner.java_rel,
        "versions/1.20.1/java25/bin/java.exe"
    );
    let rels: Vec<&str> = inner.entries.iter().map(|(r, _)| r.as_str()).collect();
    assert!(rels.contains(&"versions/1.20.1/java25/bin/java.exe"));
    assert!(rels.contains(&"versions/1.20.1/1.20.1.jar"));
    assert!(rels.contains(&"versions/1.20.1/1.20.1.json"));
    assert!(rels.contains(&"assets/indexes/5.json"));
    assert!(rels.contains(&"libraries/org/example/lib/1.0/lib-1.0.jar"));
}

/// 选的是 `.minecraft` 根目录，但 versions/<版本> 里有实例数据：也要认成版本隔离。
#[test]
fn test_pack_detects_isolated_instance_from_version_dir() {
    use mc_cleaner::packer;

    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("src").join(".minecraft");
    let ver = root.join("versions").join("1.20.1");
    fs::create_dir_all(&ver).unwrap();
    fs::write(ver.join("1.20.1.jar"), b"vanilla-jar").unwrap();
    let json = serde_json::json!({
        "id": "1.20.1",
        "mainClass": "net.minecraft.client.main.Main",
        "assetIndex": { "id": "5" },
        "libraries": [
            { "name": "org.example:lib:1.0",
              "downloads": { "artifact": { "path": "org/example/lib/1.0/lib-1.0.jar" } } }
        ]
    });
    fs::write(ver.join("1.20.1.json"), serde_json::to_vec(&json).unwrap()).unwrap();
    create_mock_jar(
        &root.join("libraries").join("org/example/lib/1.0/lib-1.0.jar"),
        &[("a.txt", b"a")],
    );
    fs::create_dir_all(root.join("assets").join("indexes")).unwrap();
    fs::write(root.join("assets").join("indexes").join("5.json"), b"{}").unwrap();
    write_obj(&root.join("assets"), "0123456789abcdef0123456789abcdef01234567", b"asset-object");
    // java 在 .minecraft 根，玩家数据（mods）在版本目录里 → 隔离实例
    fs::create_dir_all(root.join("java25").join("bin")).unwrap();
    fs::write(root.join("java25").join("bin").join("java.exe"), b"fake-java").unwrap();
    fs::create_dir_all(ver.join("mods")).unwrap();
    fs::write(ver.join("mods").join("mod.jar"), b"mod").unwrap();

    let inner = packer::build_plan(&root, &["1.20.1".to_string()], "1.20.1").unwrap();
    assert!(inner.plan.isolated, "versions/<版本> 里有 mods，应判定为版本隔离");
    assert!(packer::build_manifest(&inner).isolated);
    assert_eq!(inner.java_rel, "java25/bin/java.exe");
    let rels: Vec<&str> = inner.entries.iter().map(|(r, _)| r.as_str()).collect();
    assert!(rels.contains(&"versions/1.20.1/mods/mod.jar"));
}

#[test]
fn test_prune_deleted_languages_from_indexes() {
    use mc_cleaner::assets_scanner::prune_deleted_languages_from_indexes;

    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let assets = root.join("assets");
    let indexes = assets.join("indexes");
    fs::create_dir_all(&indexes).unwrap();

    let h_zh = format!("aa{}", "1".repeat(38));
    let h_fr = format!("bb{}", "2".repeat(38));
    let h_de = format!("cc{}", "3".repeat(38));
    let h_shared = format!("dd{}", "4".repeat(38));
    let h_sounds_json = format!("ee{}", "5".repeat(38));

    write_obj(&assets, &h_zh, br#"{"a":"zh"}"#);
    write_obj(&assets, &h_fr, br#"{"a":"fr"}"#);
    write_obj(&assets, &h_de, br#"{"a":"de"}"#);
    write_obj(&assets, &h_shared, br#"{"a":"shared"}"#);
    write_obj(&assets, &h_sounds_json, br#"{"event":{}}"#);

    let index_17 = serde_json::json!({
        "virtual": true,
        "objects": {
            "minecraft/lang/zh_cn.json": {"hash": h_zh, "size": 10},
            "minecraft/lang/fr_fr.json": {"hash": h_fr, "size": 10},
            "minecraft/lang/de_de.json": {"hash": h_de, "size": 10},
            "minecraft/lang/ja_jp.json": {"hash": h_shared, "size": 14},
            "minecraft/sounds.json": {"hash": h_sounds_json, "size": 12},
        }
    });
    let index_5 = serde_json::json!({
        "objects": {
            "minecraft/lang/fr_fr.json": {"hash": h_fr, "size": 10},
            "minecraft/lang/en_gb.json": {"hash": h_shared, "size": 14},
        }
    });
    let untouched_json = serde_json::json!({
        "objects": {
            "minecraft/lang/zh_cn.json": {"hash": h_zh, "size": 10},
        }
    });
    fs::write(indexes.join("17.json"), index_17.to_string()).unwrap();
    fs::write(indexes.join("5.json"), index_5.to_string()).unwrap();
    let untouched_raw = untouched_json.to_string();
    fs::write(indexes.join("1.json"), &untouched_raw).unwrap();

    let paths = McPaths {
        instance_dir: root.to_path_buf(),
        mc_root: root.to_path_buf(),
        assets_dir: Some(assets.clone()),
        saves_dir: None,
        mods_dir: None,
        config_dir: None,
        resourcepacks_dir: None,
        is_version_isolated: false,
        version_name: None,
    };
    let keep: HashSet<String> = ["zh_cn", "en_us", "en_gb"]
        .into_iter()
        .map(String::from)
        .collect();
    let opts = CleanOptions {
        keep_languages: keep.clone(),
        ..CleanOptions::default()
    };

    let (mut items, _, warnings) = scan_assets(&paths, &opts);
    assert!(warnings.is_empty());

    // 取消勾选 de_de，仅删除 fr_fr
    for it in &mut items {
        if it.meta.get("hash").map(String::as_str) == Some(h_de.as_str()) {
            it.checked = false;
        }
    }
    let summary = delete_items::<fn(usize, usize, &str)>(&items, true, false, 64, None);
    assert_eq!(summary.deleted_count, 1);

    let report = prune_deleted_languages_from_indexes(&assets, &items, &keep);
    assert_eq!(report.files_updated, 2);
    assert_eq!(report.entries_removed, 2);
    assert!(report.warnings.is_empty());

    let after_17: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(indexes.join("17.json")).unwrap()).unwrap();
    assert_eq!(after_17["virtual"], true);
    let objs_17 = after_17["objects"].as_object().unwrap();
    assert!(!objs_17.contains_key("minecraft/lang/fr_fr.json"));
    assert!(objs_17.contains_key("minecraft/lang/zh_cn.json"));
    assert!(objs_17.contains_key("minecraft/lang/de_de.json"));
    assert!(objs_17.contains_key("minecraft/lang/ja_jp.json"));
    assert!(objs_17.contains_key("minecraft/sounds.json"));

    let after_5: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(indexes.join("5.json")).unwrap()).unwrap();
    let objs_5 = after_5["objects"].as_object().unwrap();
    assert!(!objs_5.contains_key("minecraft/lang/fr_fr.json"));
    assert!(objs_5.contains_key("minecraft/lang/en_gb.json"));

    // 未受影响的索引文件内容保持原样
    assert_eq!(fs::read_to_string(indexes.join("1.json")).unwrap(), untouched_raw);
}

// ===================== 联网下载还原 =====================

fn restore_test_item(
    path: &std::path::Path,
    category: CategoryType,
    sub: &str,
    size: u64,
    is_dir: bool,
    meta: BTreeMap<String, String>,
) -> ScanItem {
    ScanItem {
        path: path.to_path_buf(),
        category,
        sub_category: sub.to_string(),
        size,
        reason: "测试原因".to_string(),
        relative_label: String::new(),
        checked: true,
        is_dir,
        file_count: if is_dir { 2 } else { 1 },
        meta,
    }
}

#[test]
fn test_restore_plan_records_urls_and_filtering() {
    use mc_cleaner::assets_scanner::RemovedIndexEntry;
    use mc_cleaner::models::plain_str;
    use mc_cleaner::restore_download;

    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let game = root.join(".minecraft");
    let assets = game.join("assets");
    let fr_hash = format!("bb{}", "2".repeat(38));
    let obj = assets.join("objects").join(&fr_hash[..2]).join(&fr_hash);

    // 1) assets 语言对象（带 hash）
    let mut meta = BTreeMap::new();
    meta.insert("hash".to_string(), fr_hash.clone());
    let mut asset_item =
        restore_test_item(&obj, CategoryType::Language, "语言 (fr_fr)", 123, false, meta);
    asset_item.relative_label = "assets/objects/bb/bbbbbbbbbbbb...".to_string();

    // 2) 资源包内的语言文件（没有 hash，不能从官方源下载）
    let rp_lang = game
        .join("resourcepacks")
        .join("pack")
        .join("assets")
        .join("minecraft")
        .join("lang")
        .join("fr_fr.json");
    let rp_item = restore_test_item(
        &rp_lang,
        CategoryType::Language,
        "资源包语言",
        50,
        false,
        BTreeMap::new(),
    );

    // 3) 依赖库单文件 + 整目录 + 下载残留
    let lib_file = game
        .join("libraries")
        .join("com")
        .join("example")
        .join("demo")
        .join("1.0")
        .join("demo-1.0.jar");
    let mut lib_item = restore_test_item(
        &lib_file,
        CategoryType::Library,
        "未被引用的依赖库",
        500,
        false,
        BTreeMap::new(),
    );
    lib_item.relative_label = "libraries/com/example/demo/1.0/demo-1.0.jar".to_string();

    let lib_dir = game.join("libraries").join("org").join("old").join("2.0");
    let lib_dir_file_a = lib_dir.join("old-2.0.jar");
    let lib_dir_file_b = lib_dir.join("old-2.0.pom");
    let lib_dir_file_part = lib_dir.join("old-2.0.jar.part");
    fs::create_dir_all(&lib_dir).unwrap();
    fs::write(&lib_dir_file_a, vec![1u8; 30]).unwrap();
    fs::write(&lib_dir_file_b, vec![2u8; 10]).unwrap();
    fs::write(&lib_dir_file_part, vec![3u8; 5]).unwrap();
    let mut dir_item = restore_test_item(
        &lib_dir,
        CategoryType::Library,
        "未被引用的依赖目录",
        40,
        true,
        BTreeMap::new(),
    );
    dir_item.relative_label = "libraries/org/old/2.0".to_string();

    let junk_file = lib_dir.join("x.jar.tmp");
    let mut junk_item = restore_test_item(
        &junk_file,
        CategoryType::Library,
        "下载残留",
        5,
        false,
        BTreeMap::new(),
    );
    junk_item.relative_label = "libraries/org/old/2.0/x.jar.tmp".to_string();

    // 4) 本地痕迹类无法联网下载
    let log_item = restore_test_item(
        &game.join("logs").join("latest.log"),
        CategoryType::Trace,
        "运行日志",
        10,
        false,
        BTreeMap::new(),
    );

    let items = vec![
        asset_item.clone(),
        rp_item,
        lib_item.clone(),
        dir_item,
        junk_item,
        log_item,
    ];
    let planned = restore_download::plan_records(&items, Some(&assets), "E:\\game", 1000);
    // asset 1 + 依赖库单文件 1 + 整目录展开 2（jar / pom，跳过 .part）= 4
    assert_eq!(planned.len(), 4, "planned: {:?}", planned.iter().map(|r| &r.url).collect::<Vec<_>>());

    let asset_rec = planned
        .iter()
        .find(|r| r.kind == "asset")
        .unwrap()
        .clone();
    assert_eq!(
        asset_rec.url,
        format!(
            "https://resources.download.minecraft.net/{}/{}",
            &fr_hash[..2], fr_hash
        )
    );
    assert_eq!(asset_rec.sha1.as_deref(), Some(fr_hash.as_str()));
    assert_eq!(asset_rec.path, plain_str(&obj));
    assert!(planned.iter().all(|r| !r.path.contains("resourcepacks")));
    assert!(!planned.iter().any(|r| r.path.contains("logs")));
    assert!(!planned.iter().any(|r| r.path.ends_with(".part") || r.path.ends_with(".tmp")));

    let lib_rec = planned.iter().find(|r| r.path == plain_str(&lib_file)).unwrap();
    assert_eq!(lib_rec.kind, "library");
    assert_eq!(
        lib_rec.url,
        "https://libraries.minecraft.net/com/example/demo/1.0/demo-1.0.jar"
    );
    let dir_urls: Vec<&str> = planned
        .iter()
        .filter(|r| r.kind == "library" && r.path != plain_str(&lib_file))
        .map(|r| r.url.as_str())
        .collect();
    assert!(dir_urls.contains(&"https://libraries.minecraft.net/org/old/2.0/old-2.0.jar"));
    assert!(dir_urls.contains(&"https://libraries.minecraft.net/org/old/2.0/old-2.0.pom"));

    // 仅对删除后确实不存在的路径生成记录；id 与已有 id 不冲突
    fs::create_dir_all(obj.parent().unwrap()).unwrap();
    fs::write(&obj, b"x").unwrap(); // 模拟删除失败仍存在 -> 应被过滤
    let finished = restore_download::finalize_records(planned, &["r1000-0".to_string()], 1000);
    assert!(finished.iter().all(|r| r.path != plain_str(&obj)));
    assert!(!finished.is_empty());
    let ids: HashSet<&str> = finished.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids.len(), finished.len());
    assert!(!ids.contains("r1000-0"));

    // 索引条目只挂到 hash 匹配的 asset 记录上
    let removed = vec![RemovedIndexEntry {
        index_file: "C:\\game\\assets\\indexes\\17.json".to_string(),
        vpath: "minecraft/lang/fr_fr.json".to_string(),
        hash: fr_hash.clone(),
        size: 123,
    }];
    let mut recs = vec![asset_rec.clone()];
    restore_download::attach_index_refs(&mut recs, &removed);
    assert_eq!(recs[0].index_refs.len(), 1);
    assert_eq!(recs[0].index_refs[0].vpath, "minecraft/lang/fr_fr.json");
    assert_eq!(recs[0].index_refs[0].size, 123);
    // 重复挂载不会产生重复条目
    restore_download::attach_index_refs(&mut recs, &removed);
    assert_eq!(recs[0].index_refs.len(), 1);
}

#[test]
fn test_restore_download_end_to_end_with_local_server() {
    use mc_cleaner::models::plain_str;
    use mc_cleaner::restore_download::{self, CleanedRecord, IndexRef};
    use std::io::{Read, Write};

    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let game = root.join("game");
    let assets = game.join("assets");
    let indexes = assets.join("indexes");
    fs::create_dir_all(&indexes).unwrap();

    // 资源对象的内容寻址 hash = 内容 SHA-1；h_bad 用任意 hash 模拟校验失败
    let fr_content = br#"{"hello":"bonjour"}"#.to_vec();
    let h_fr = restore_download::sha1_hex(&fr_content);
    let h_bad = format!("cc{}", "3".repeat(38));
    // SHA-1("abc")
    let h_lib = "a9993e364706816aba3e25717850c26c9cd0d89d";
    let lib_content = b"abc".to_vec();
    let bad_content = b"tampered-content".to_vec();

    // 本地 HTTP 服务器模拟官方源
    let routes: Vec<(String, Vec<u8>)> = vec![
        (format!("/bb/{h_fr}"), fr_content.clone()),
        (format!("/cc/{h_bad}"), bad_content.clone()),
        ("/lib/demo-1.0.jar".to_string(), lib_content.clone()),
        (
            "/lib/demo-1.0.jar.sha1".to_string(),
            format!("{h_lib}  demo-1.0.jar\n").into_bytes(),
        ),
        ("/nojs/demo.jar".to_string(), lib_content.clone()),
    ];
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let path = req
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("")
                .to_string();
            let body = routes.iter().find(|(p, _)| *p == path).map(|(_, b)| b.clone());
            let resp = match body {
                Some(b) => {
                    let mut head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        b.len()
                    )
                    .into_bytes();
                    head.extend_from_slice(&b);
                    head
                }
                None => {
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_vec()
                }
            };
            let _ = stream.write_all(&resp);
            let _ = stream.flush();
        }
    });
    let base = format!("http://127.0.0.1:{port}");

    let index_file = indexes.join("17.json");
    let index_doc = serde_json::json!({
        "virtual": true,
        "objects": {
            "minecraft/lang/zh_cn.json": {"hash": format!("aa{}", "1".repeat(38)), "size": 10},
        }
    });
    fs::write(&index_file, index_doc.to_string()).unwrap();

    let fr_path = assets.join("objects").join(&h_fr[..2]).join(&h_fr);
    let bad_path = assets.join("objects").join(&h_bad[..2]).join(&h_bad);
    let lib_path = game.join("libraries").join("demo").join("demo-1.0.jar");
    let lib_no_sha_path = game.join("libraries").join("nojs").join("demo.jar");
    let present_path = game.join("assets").join("objects").join("aa").join("present");
    fs::create_dir_all(present_path.parent().unwrap()).unwrap();
    fs::write(&present_path, b"already").unwrap();

    let make = |id: &str,
                kind: &str,
                path: &std::path::Path,
                url: String,
                sha1: Option<String>,
                size: u64,
                index_refs: Vec<IndexRef>| CleanedRecord {
        id: id.to_string(),
        kind: kind.to_string(),
        kind_label: kind.to_string(),
        path: plain_str(path),
        url,
        sha1,
        size,
        category: "语言文件".to_string(),
        sub_category: "语言 (fr_fr)".to_string(),
        reason: "测试".to_string(),
        source_dir: "E:\\game".to_string(),
        cleaned_at_ms: 1000,
        restored: false,
        restored_at_ms: None,
        index_refs,
    };
    let records = vec![
        make(
            "asset-ok",
            "asset",
            &fr_path,
            format!("{base}/bb/{h_fr}"),
            Some(h_fr.clone()),
            fr_content.len() as u64,
            vec![IndexRef {
                index_file: plain_str(&index_file),
                vpath: "minecraft/lang/fr_fr.json".to_string(),
                size: fr_content.len() as u64,
                restored: false,
            }],
        ),
        make(
            "asset-bad",
            "asset",
            &bad_path,
            format!("{base}/cc/{h_bad}"),
            Some("00".repeat(20)),
            bad_content.len() as u64,
            vec![],
        ),
        make(
            "lib-ok",
            "library",
            &lib_path,
            format!("{base}/lib/demo-1.0.jar"),
            None,
            lib_content.len() as u64,
            vec![],
        ),
        make(
            "lib-nosha",
            "library",
            &lib_no_sha_path,
            format!("{base}/nojs/demo.jar"),
            None,
            lib_content.len() as u64,
            vec![],
        ),
        make(
            "asset-present",
            "asset",
            &present_path,
            format!("{base}/bb/{h_fr}"),
            Some(h_fr.clone()),
            7,
            vec![],
        ),
    ];
    let history = root.join("mc_cleaner_restore.json");
    restore_download::save_history(&history, &records).unwrap();

    // 列表：按 id 可查，已存在的文件 exists_on_disk 为 true
    let cands = restore_download::list_candidates(&history);
    assert_eq!(cands.len(), 5);
    assert!(cands.iter().find(|c| c.id == "asset-present").unwrap().exists_on_disk);
    assert!(!cands.iter().find(|c| c.id == "asset-ok").unwrap().exists_on_disk);
    assert_eq!(cands.iter().find(|c| c.id == "asset-ok").unwrap().pending_index_refs, 1);
    assert!(cands.iter().find(|c| c.id == "asset-ok").unwrap().url.starts_with("http://"));
    assert_eq!(
        cands.iter().find(|c| c.id == "asset-ok").unwrap().host,
        format!("127.0.0.1:{port}")
    );

    // 逐条还原（模拟用户勾选了全部 5 条）
    let ids: Vec<String> = cands.iter().map(|c| c.id.clone()).collect();
    let mut events: Vec<(bool, String)> = Vec::new();
    let out = restore_download::restore_records(&history, &ids, |_p, _t, _label, ok, msg| {
        events.push((ok, msg.to_string()))
    })
    .unwrap();
    assert_eq!(out.requested, 5);
    assert_eq!(events.len(), 5);
    assert_eq!(out.downloaded_count, 3); // asset-ok + lib-ok + lib-nosha
    assert_eq!(out.already_present_count, 1); // asset-present
    assert_eq!(out.failed.len(), 1); // asset-bad
    assert!(out.failed[0].error.contains("SHA-1 校验失败"), "{:?}", out.failed);
    assert_eq!(out.index_entries_restored, 1);
    assert!(out.warnings.is_empty(), "warnings: {:?}", out.warnings);

    assert_eq!(fs::read(&fr_path).unwrap(), fr_content);
    assert_eq!(fs::read(&lib_path).unwrap(), lib_content);
    assert_eq!(fs::read(&lib_no_sha_path).unwrap(), lib_content);
    assert!(!bad_path.exists()); // 校验失败不写入游戏目录
    // 没有遗留临时下载文件
    assert!(!assets
        .join("objects")
        .join(&h_bad[..2])
        .join(format!(".{h_bad}.mc-cleaner-download.tmp"))
        .exists());

    // 语言文件还原后，清理时被移除的索引条目已写回
    let after: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&index_file).unwrap()).unwrap();
    assert_eq!(after["virtual"], true);
    let objs = after["objects"].as_object().unwrap();
    assert!(objs.contains_key("minecraft/lang/zh_cn.json"));
    assert_eq!(objs["minecraft/lang/fr_fr.json"]["hash"], h_fr);
    assert_eq!(
        objs["minecraft/lang/fr_fr.json"]["size"].as_u64(),
        Some(fr_content.len() as u64)
    );

    // 还原状态已写回历史文件
    let saved = restore_download::load_history(&history);
    let by_id = |id: &str| saved.iter().find(|r| r.id == id).unwrap();
    assert!(by_id("asset-ok").restored);
    assert!(by_id("asset-ok").index_refs[0].restored);
    assert!(by_id("asset-present").restored);
    assert!(by_id("lib-ok").restored);
    assert!(!by_id("asset-bad").restored);
    // 已还原的条目不会再次下载
    let again = restore_download::restore_records(&history, &["asset-ok".to_string()], |_, _, _, _, _| {});
    assert!(again.is_err());

    // 清除已还原记录 / 全部清除
    assert_eq!(restore_download::clear_history(&history, true).unwrap(), 4);
    let left = restore_download::load_history(&history);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, "asset-bad");
    assert_eq!(restore_download::clear_history(&history, false).unwrap(), 1);
    assert!(!history.exists());
}