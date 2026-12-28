//! 打包版启动器的终端界面：固定头部 + 滚动日志。
//!
//! 屏幕排布（行号从 0 开始）：
//!
//! ```text
//! 版本：1.20.1
//! java：17.0.1
//! 玩家名：Steve
//! 启动进度：42%
//! 启动步骤：解压游戏文件（3/6）
//! ----------------------------------------------------------------（填满整行）
//! （游戏日志，自动滚动到最新一行）
//! ```
//!
//! 布局计算是纯函数（`layout`），控制台读写在 `Console` 里，方便单独测试。

use std::collections::VecDeque;

/// 顶部固定区域的行数：5 行信息 + 1 行分割线。
pub const HEADER_ROWS: usize = 6;
/// 小于这个宽度就按这个宽度排版（避免除零与错位）。
const MIN_WIDTH: usize = 20;
/// 小于这个高度就按这个高度排版。
const MIN_HEIGHT: usize = 10;

// ---------------------------------------------------------------- 文本宽度

/// 单个字符占几列（东亚宽字符算 2 列）。
fn char_width(c: char) -> usize {
    let u = c as u32;
    if u == 0 {
        return 0;
    }
    if u < 0x20 || u == 0x7f {
        return 0;
    }
    if (0x0300..=0x036F).contains(&u) || (0x200B..=0x200F).contains(&u) {
        return 0;
    }
    let wide = (0x1100..=0x115F).contains(&u)
        || (0x2E80..=0x303E).contains(&u)
        || (0x3041..=0x33FF).contains(&u)
        || (0x3400..=0x4DBF).contains(&u)
        || (0x4E00..=0x9FFF).contains(&u)
        || (0xA000..=0xA4CF).contains(&u)
        || (0xAC00..=0xD7A3).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
        || (0xFE30..=0xFE6F).contains(&u)
        || (0xFF00..=0xFF60).contains(&u)
        || (0xFFE0..=0xFFE6).contains(&u)
        || (0x1F300..=0x1F64F).contains(&u)
        || (0x1F900..=0x1F9FF).contains(&u)
        || (0x20000..=0x3FFFD).contains(&u);
    if wide {
        2
    } else {
        1
    }
}

/// 字符串占多少列。
pub fn disp_width(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

/// 把控制字符换成可见形式（日志里偶尔出现）。
fn sanitize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\t' => out.push_str("    "),
            '\r' => {}
            c if (c as u32) < 0x20 || c == '\u{7f}' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// 截断到不超过 `width` 列。
pub fn truncate_to_width(s: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let w = char_width(c);
        if used + w > width {
            break;
        }
        used += w;
        out.push(c);
    }
    out
}

/// 按列宽换行（不拆宽字符）。
pub fn wrap_to_width(s: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut used = 0;
    for c in s.chars() {
        let chunk = match c {
            '\t' => "    ".to_string(),
            '\r' => continue,
            c if (c as u32) < 0x20 || c == '\u{7f}' => " ".to_string(),
            c => c.to_string(),
        };
        for c in chunk.chars() {
            let w = char_width(c);
            if used + w > width && !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
                used = 0;
            }
            cur.push(c);
            used += w;
        }
    }
    lines.push(cur);
    lines
}

// ---------------------------------------------------------------- 布局

/// 渲染所需的一帧状态。
pub struct Snapshot<'a> {
    pub version: &'a str,
    pub java: &'a str,
    pub player: &'a str,
    /// 0~100。
    pub percent: f64,
    /// 当前步骤（1 开始）。
    pub step: usize,
    pub total_steps: usize,
    pub step_name: &'a str,
}

/// 多实例选择界面的排布。
///
/// 顶部沿用三行信息，中间是实例列表，底部是操作提示。
pub fn layout_picker(
    version_line: &str,
    player_line: &str,
    dir_line: &str,
    items: &[String],
    selected: usize,
    width: usize,
    height: usize,
) -> Frame {
    let width = width.max(MIN_WIDTH);
    let height = height.max(MIN_HEIGHT);
    let mut rows: Vec<String> = Vec::with_capacity(height);
    rows.push(fit_line(version_line.to_string(), width));
    rows.push(fit_line(player_line.to_string(), width));
    rows.push(fit_line(dir_line.to_string(), width));
    rows.push("-".repeat(width));
    rows.push(fit_line(
        format!("检测到 {} 个实例，请选择要启动的：", items.len()),
        width,
    ));

    let mut hint_rows: Vec<(usize, usize)> = Vec::new();
    for (i, name) in items.iter().enumerate() {
        if rows.len() + 2 >= height {
            break;
        }
        let marker = if i == selected { '>' } else { ' ' };
        hint_rows.push((rows.len(), i));
        rows.push(fit_line(format!("  {marker} {name}"), width));
    }
    rows.push("-".repeat(width));
    rows.push(fit_line(
        "↑↓ 选择，回车确认；也可以直接点击上面的实例".to_string(),
        width,
    ));

    rows.truncate(height);
    while rows.len() < height {
        rows.push(String::new());
    }

    Frame {
        rows,
        hint_rows,
    }
}

/// 算好的一帧：每行文本 + 可点击列表行位置。
pub struct Frame {
    pub rows: Vec<String>,
    /// 可点击列表每一行对应的选项序号（供多实例选择界面鼠标点击命中）。
    pub hint_rows: Vec<(usize, usize)>,
}

/// 把一帧拼成要写进控制台的文本（每行结束擦除到行尾，行间用 `\r\n`）。
pub fn frame_body(frame: &Frame) -> String {
    let mut buf = String::with_capacity(frame.rows.len() * 96);
    for (i, row) in frame.rows.iter().enumerate() {
        buf.push_str(row);
        buf.push_str("\x1b[K");
        if i + 1 < frame.rows.len() {
            buf.push_str("\r\n");
        }
    }
    buf
}

fn fit_line(s: String, width: usize) -> String {
    truncate_to_width(&s, width)
}

/// 计算一帧的排布。
pub fn layout(snap: &Snapshot, logs: &VecDeque<String>, width: usize, height: usize) -> Frame {
    let width = width.max(MIN_WIDTH);
    let height = height.max(MIN_HEIGHT);

    let mut rows: Vec<String> = Vec::with_capacity(height);
    rows.push(fit_line(format!("版本：{}", snap.version), width));
    rows.push(fit_line(format!("java：{}", snap.java), width));
    rows.push(fit_line(format!("玩家名：{}", snap.player), width));
    rows.push(fit_line(
        format!("启动进度：{:.0}%", snap.percent.clamp(0.0, 100.0)),
        width,
    ));
    rows.push(fit_line(
        format!(
            "启动步骤：{}（{}/{}）",
            snap.step_name, snap.step, snap.total_steps
        ),
        width,
    ));
    rows.push("-".repeat(width));

    let log_rows = height.saturating_sub(HEADER_ROWS);

    // 日志：从最新一行往前取，凑满日志区域
    let mut picked: VecDeque<String> = VecDeque::new();
    'outer: for line in logs.iter().rev() {
        for seg in wrap_to_width(&sanitize(line), width).into_iter().rev() {
            if picked.len() >= log_rows {
                break 'outer;
            }
            picked.push_front(seg);
        }
    }
    // 顶部补空行，让最新日志贴着底部
    while rows.len() < HEADER_ROWS + log_rows.saturating_sub(picked.len()) {
        rows.push(String::new());
    }
    rows.extend(picked);

    rows.truncate(height);
    while rows.len() < height {
        rows.push(String::new());
    }

    Frame {
        rows,
        hint_rows: Vec::new(),
    }
}

// ---------------------------------------------------------------- 控制台

/// 输入事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiEvent {
    Enter,
    Up,
    Down,
    Escape,
    CtrlC,
    /// 终端尺寸变化。
    Resize(usize, usize),
    /// 鼠标左键点击（0 开始的行）。
    Click(usize),
}

#[cfg(windows)]
mod platform {
    use super::{disp_width, Frame, UiEvent};
    use std::ffi::c_void;

    type Handle = *mut c_void;

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    const ATTACH_PARENT_PROCESS: u32 = 0xFFFF_FFFF;

    const ENABLE_PROCESSED_OUTPUT: u32 = 0x0001;
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;
    const ENABLE_EXTENDED_FLAGS: u32 = 0x0080;
    const ENABLE_WINDOW_INPUT: u32 = 0x0008;
    const ENABLE_MOUSE_INPUT: u32 = 0x0010;

    const KEY_EVENT: u16 = 0x0001;
    const MOUSE_EVENT: u16 = 0x0002;
    const WINDOW_BUFFER_SIZE_EVENT: u16 = 0x0004;

    const VK_RETURN: u16 = 0x0D;
    const VK_ESCAPE: u16 = 0x1B;
    const VK_UP: u16 = 0x26;
    const VK_DOWN: u16 = 0x28;
    const LEFT_CTRL_PRESSED: u32 = 0x0008;
    const FROM_LEFT_1ST_BUTTON_PRESSED: u32 = 0x0001;
    const MOUSE_MOVED: u32 = 0x0001;
    const MOUSE_WHEELED: u32 = 0x0004;
    const MOUSE_HWHEELED: u32 = 0x0008;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Coord {
        x: i16,
        y: i16,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SmallRect {
        left: i16,
        top: i16,
        right: i16,
        bottom: i16,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ScreenBufferInfo {
        size: Coord,
        cursor_position: Coord,
        attributes: u16,
        window: SmallRect,
        maximum_window_size: Coord,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct KeyEventRecord {
        key_down: i32,
        repeat_count: u16,
        virtual_key_code: u16,
        virtual_scan_code: u16,
        u_char: u16,
        control_key_state: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MouseEventRecord {
        mouse_position: Coord,
        button_state: u32,
        control_key_state: u32,
        event_flags: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct WindowBufferSizeRecord {
        size: Coord,
    }

    #[repr(C)]
    union EventUnion {
        key: KeyEventRecord,
        mouse: MouseEventRecord,
        resize: WindowBufferSizeRecord,
        raw: [u32; 4],
    }

    #[repr(C)]
    struct InputRecord {
        event_type: u16,
        _pad: u16,
        event: EventUnion,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn AllocConsole() -> i32;
        fn AttachConsole(pid: u32) -> i32;
        fn GetConsoleMode(h: Handle, mode: *mut u32) -> i32;
        fn SetConsoleMode(h: Handle, mode: u32) -> i32;
        fn GetConsoleScreenBufferInfo(h: Handle, info: *mut ScreenBufferInfo) -> i32;
        fn WriteConsoleW(
            h: Handle,
            buf: *const u16,
            len: u32,
            written: *mut u32,
            reserved: *mut c_void,
        ) -> i32;
        fn ReadConsoleInputW(
            h: Handle,
            buf: *mut InputRecord,
            len: u32,
            read: *mut u32,
        ) -> i32;
        fn GetNumberOfConsoleInputEvents(h: Handle, count: *mut u32) -> i32;
        fn SetConsoleTitleW(title: *const u16) -> i32;
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            sec: *mut c_void,
            disposition: u32,
            flags: u32,
            template: Handle,
        ) -> Handle;
        fn CloseHandle(h: Handle) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn open_console(name: &str) -> Option<Handle> {
        let w = wide(name);
        let h = unsafe {
            CreateFileW(
                w.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if h.is_null() || h as isize == -1 {
            None
        } else {
            Some(h)
        }
    }

    /// 已接管的控制台。
    pub struct Console {
        out: Handle,
        inp: Handle,
        old_out_mode: u32,
        old_in_mode: u32,
        vt: bool,
        width: usize,
        height: usize,
        origin: (usize, usize),
    }

    impl Console {
        /// 接管当前控制台；没有就新建一个。失败返回 `None`（此时只能无界面运行）。
        pub fn attach() -> Option<Console> {
            let mut mode = 0u32;
            let mut have = false;
            if let Some(h) = open_console("CONOUT$") {
                if unsafe { GetConsoleMode(h, &mut mode) } != 0 {
                    have = true;
                }
                unsafe {
                    CloseHandle(h);
                }
            }
            if !have && unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } == 0 {
                if unsafe { AllocConsole() } == 0 {
                    return None;
                }
            }

            let out = open_console("CONOUT$")?;
            let inp = open_console("CONIN$")?;
            let title = wide("Minecraft");
            unsafe {
                SetConsoleTitleW(title.as_ptr());
            }

            let mut old_out_mode = 0u32;
            let mut old_in_mode = 0u32;
            unsafe {
                GetConsoleMode(out, &mut old_out_mode);
                GetConsoleMode(inp, &mut old_in_mode);
            }
            let vt = unsafe {
                SetConsoleMode(
                    out,
                    old_out_mode | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING,
                ) != 0
            };
            unsafe {
                SetConsoleMode(
                    inp,
                    ENABLE_EXTENDED_FLAGS | ENABLE_WINDOW_INPUT | ENABLE_MOUSE_INPUT,
                );
            }

            let mut con = Console {
                out,
                inp,
                old_out_mode,
                old_in_mode,
                vt,
                width: 0,
                height: 0,
                origin: (0, 0),
            };
            con.refresh_size();
            Some(con)
        }

        pub fn vt(&self) -> bool {
            self.vt
        }

        fn refresh_size(&mut self) {
            let mut info: ScreenBufferInfo = unsafe { std::mem::zeroed() };
            if unsafe { GetConsoleScreenBufferInfo(self.out, &mut info) } == 0 {
                self.width = 100;
                self.height = 30;
                self.origin = (0, 0);
                return;
            }
            self.width = (info.window.right - info.window.left + 1).max(1) as usize;
            self.height = (info.window.bottom - info.window.top + 1).max(1) as usize;
            self.origin = (info.window.left.max(0) as usize, info.window.top.max(0) as usize);
        }

        pub fn size(&mut self) -> (usize, usize) {
            self.refresh_size();
            (self.width, self.height)
        }

        pub fn write(&mut self, s: &str) {
            let buf: Vec<u16> = s.encode_utf16().collect();
            if buf.is_empty() {
                return;
            }
            let mut written = 0u32;
            unsafe {
                WriteConsoleW(
                    self.out,
                    buf.as_ptr(),
                    buf.len() as u32,
                    &mut written,
                    std::ptr::null_mut(),
                );
            }
        }

        fn move_to(&mut self, row: usize, col: usize) {
            let r = self.origin.1 + row + 1;
            let c = self.origin.0 + col + 1;
            let seq = format!("\x1b[{r};{c}H");
            self.write(&seq);
        }

        /// 进入界面：备用屏幕缓冲、关掉自动换行、隐藏光标。
        pub fn enter(&mut self) {
            self.write("\x1b[?1049h\x1b[?7l\x1b[2J\x1b[?25l");
            self.move_to(0, 0);
        }

        /// 退出界面并恢复控制台状态。
        pub fn leave(&mut self) {
            self.write("\x1b[?25h\x1b[?7h\x1b[?1049l");
            unsafe {
                SetConsoleMode(self.out, self.old_out_mode);
                SetConsoleMode(self.inp, self.old_in_mode);
            }
        }

        /// 画一帧：定位到左上角逐行覆盖。
        pub fn paint(&mut self, frame: &Frame) {
            self.move_to(0, 0);
            let body = super::frame_body(frame);
            self.write(&body);
        }

        /// 取当前缓冲的输入事件（不阻塞）。
        pub fn poll(&mut self, out: &mut Vec<UiEvent>) {
            let mut count = 0u32;
            if unsafe { GetNumberOfConsoleInputEvents(self.inp, &mut count) } == 0 || count == 0 {
                return;
            }
            let mut recs: [InputRecord; 32] = unsafe { std::mem::zeroed() };
            let mut read = 0u32;
            if unsafe { ReadConsoleInputW(self.inp, recs.as_mut_ptr(), 32, &mut read) } == 0 {
                return;
            }
            for rec in recs.iter().take(read.min(32) as usize) {
                match rec.event_type {
                    KEY_EVENT => {
                        let key = unsafe { rec.event.key };
                        if key.key_down == 0 {
                            continue;
                        }
                        let ctrl = key.control_key_state & LEFT_CTRL_PRESSED != 0;
                        match key.virtual_key_code {
                            VK_RETURN => out.push(UiEvent::Enter),
                            VK_ESCAPE => out.push(UiEvent::Escape),
                            VK_UP => out.push(UiEvent::Up),
                            VK_DOWN => out.push(UiEvent::Down),
                            _ => {
                                let unit = key.u_char;
                                if ctrl && (unit == 3 || unit == 67) {
                                    out.push(UiEvent::CtrlC);
                                }
                            }
                        }
                    }
                    MOUSE_EVENT => {
                        let m = unsafe { rec.event.mouse };
                        if m.event_flags & MOUSE_MOVED != 0 {
                            continue;
                        }
                        if m.event_flags & (MOUSE_WHEELED | MOUSE_HWHEELED) != 0 {
                            continue;
                        }
                        if m.button_state & FROM_LEFT_1ST_BUTTON_PRESSED == 0 {
                            continue;
                        }
                        let row = (m.mouse_position.y as isize - self.origin.1 as isize).max(0) as usize;
                        out.push(UiEvent::Click(row));
                    }
                    WINDOW_BUFFER_SIZE_EVENT => {
                        self.refresh_size();
                        out.push(UiEvent::Resize(self.width, self.height));
                    }
                    _ => {}
                }
            }
        }
    }

    /// 命令行里一个字符占几列（测试用）。
    #[allow(dead_code)]
    pub fn width_of(s: &str) -> usize {
        disp_width(s)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::mem::size_of;

        #[test]
        fn win32_struct_layout_matches_headers() {
            // Win32 头文件里的尺寸，写错一位就会读出垃圾数据。
            assert_eq!(size_of::<Coord>(), 4);
            assert_eq!(size_of::<SmallRect>(), 8);
            assert_eq!(size_of::<ScreenBufferInfo>(), 22);
            assert_eq!(size_of::<KeyEventRecord>(), 16);
            assert_eq!(size_of::<MouseEventRecord>(), 16);
            assert_eq!(size_of::<InputRecord>(), 20);
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::UiEvent;

    pub struct Console;

    impl Console {
        pub fn attach() -> Option<Console> {
            None
        }
        pub fn vt(&self) -> bool {
            false
        }
        pub fn size(&mut self) -> (usize, usize) {
            (0, 0)
        }
        pub fn enter(&mut self) {}
        pub fn leave(&mut self) {}
        pub fn write(&mut self, _s: &str) {}
        pub fn paint(&mut self, _frame: &super::Frame) {}
        pub fn poll(&mut self, _out: &mut Vec<UiEvent>) {}
    }
}

pub use platform::Console;

#[cfg(test)]
mod tests {
    use super::*;

    fn snap<'a>() -> Snapshot<'a> {
        Snapshot {
            version: "1.20.1",
            java: "17.0.1",
            player: "Steve",
            percent: 42.4,
            step: 3,
            total_steps: 6,
            step_name: "解压游戏文件",
        }
    }

    #[test]
    fn header_matches_requested_format() {
        let logs: VecDeque<String> = VecDeque::new();
        let f = layout(&snap(), &logs, 80, 24);
        assert_eq!(f.rows[0], "版本：1.20.1");
        assert_eq!(f.rows[1], "java：17.0.1");
        assert_eq!(f.rows[2], "玩家名：Steve");
        assert_eq!(f.rows[3], "启动进度：42%");
        assert_eq!(f.rows[4], "启动步骤：解压游戏文件（3/6）");
        assert_eq!(f.rows[5], "-".repeat(80));
        assert_eq!(f.rows.len(), 24);
    }

    #[test]
    fn picker_lists_instances_and_marks_selection() {
        let items = vec!["26.3".to_string(), "1.20.1".to_string()];
        let f = layout_picker("版本：26.3", "玩家名：Steve", "游戏目录：.minecraft", &items, 1, 80, 20);
        assert_eq!(f.rows.len(), 20);
        assert_eq!(f.rows[4], "检测到 2 个实例，请选择要启动的：");
        assert!(f.rows[5].contains("26.3") && f.rows[5].contains(' '));
        assert!(f.rows[6].contains('>') && f.rows[6].contains("1.20.1"));
        assert_eq!(f.hint_rows, vec![(5, 0), (6, 1)]);
    }

    #[test]
    fn logs_are_wrapped_and_bottom_aligned() {
        let mut logs: VecDeque<String> = VecDeque::new();
        for i in 0..50 {
            logs.push_back(format!("line {i}"));
        }
        let f = layout(&snap(), &logs, 40, 20);
        // 日志区 6..20，共 14 行，最后一行是最新日志
        assert_eq!(f.rows[19], "line 49");
        assert_eq!(f.rows[6], "line 36");
        assert!(f.hint_rows.is_empty());
    }

    #[test]
    fn wide_chars_count_as_two_columns() {
        assert_eq!(disp_width("abc"), 3);
        assert_eq!(disp_width("中文"), 4);
        assert_eq!(truncate_to_width("中文abc", 5), "中文a");
        let w = wrap_to_width("中中中中", 4);
        assert_eq!(w, vec!["中中".to_string(), "中中".to_string()]);
    }

    #[test]
    fn frame_body_clears_every_line_and_never_wraps() {
        let mut logs: VecDeque<String> = VecDeque::new();
        logs.push_back("这是一条很长很长的中文日志，用来检查换行之后每一行的显示宽度都不会超过终端宽度，否则整块布局就会错位。".to_string());
        let f = layout(&snap(), &logs, 40, 16);
        let body = frame_body(&f);
        assert_eq!(body.matches("\x1b[K").count(), 16);
        assert_eq!(body.matches("\r\n").count(), 15);
        assert!(!body.ends_with('\n'));
        for row in &f.rows {
            assert!(disp_width(row) <= 40, "行过宽：{row}");
        }
    }
}
