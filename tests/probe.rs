use mc_cleaner::{launch_script, path_resolver};
use std::path::Path;

#[test]
fn probe_instance() {
    let dir = std::env::var("PROBE_DIR").unwrap_or_default();
    let version = std::env::var("PROBE_VERSION").unwrap_or_default();
    if dir.is_empty() {
        return;
    }
    let paths = path_resolver::resolve_mc_paths(Path::new(&dir), Some(version.as_str()), None);
    println!("instance_dir = {}", paths.instance_dir.display());
    println!("mc_root      = {}", paths.mc_root.display());
    let opts = launch_script::LaunchOptions {
        java_path: std::env::var("PROBE_JAVA").unwrap_or_default(),
        extract_natives: false,
        ..Default::default()
    };
    match launch_script::build_plan(&paths, &version, &opts) {
        Ok(plan) => {
            println!("game_dir   = {}", plan.game_dir.display());
            println!("java       = [{}]", plan.java_command);
            println!("java_src   = {}", plan.java_source);
            println!("main_class = {}", plan.main_class);
            println!("natives    = {:?}", plan.native_jars);
            println!("warnings   = {:#?}", plan.warnings);
            let cmd = launch_script::build_command(&plan, &opts, None);
            println!("CMD| {} {}", cmd.java, cmd.args.join(" "));
            println!("CLASSPATH| {}", cmd.classpath);
            println!("CMD_WARN| {:#?}", cmd.warnings);
        }
        Err(e) => println!("ERR {e}"),
    }
}
