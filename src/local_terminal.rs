use std::io::{self, Write};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Event {
    Char(char),
    #[cfg_attr(windows, allow(dead_code))]
    Paste(String),
    Up,
    Down,
    Left,
    Right,
    Enter,
    Esc,
    Backspace,
    Delete,
    Home,
    End,
    Tab,
    Clear,
    Resize,
    Interrupt,
}

pub struct LocalTerminal {
    platform: platform::Terminal,
    active: bool,
}

impl LocalTerminal {
    pub fn enter() -> io::Result<Self> {
        let mut terminal = Self {
            platform: platform::Terminal::new()?,
            active: false,
        };
        terminal.activate(false)?;
        Ok(terminal)
    }

    pub fn size(&self) -> io::Result<(u16, u16)> {
        self.platform.size()
    }

    pub fn read_event(&mut self) -> io::Result<Event> {
        self.platform.read_event()
    }

    pub fn suspend(&mut self) -> io::Result<()> {
        if !self.active {
            return Ok(());
        }
        let screen = screen_mode(false);
        let mode = self.platform.leave();
        self.active = mode.is_err();
        screen.and(mode)
    }

    pub fn resume(&mut self) -> io::Result<()> {
        self.activate(true)
    }

    fn activate(&mut self, reset_screen: bool) -> io::Result<()> {
        if self.active {
            return Ok(());
        }
        self.platform.enter()?;
        self.active = true;
        // fixed: an interrupted SSH child can leave its alternate screen active.
        let result = if reset_screen {
            screen_mode(false).and_then(|()| screen_mode(true))
        } else {
            screen_mode(true)
        };
        if let Err(error) = result {
            let _ = self.suspend();
            return Err(error);
        }
        Ok(())
    }
}

impl Drop for LocalTerminal {
    fn drop(&mut self) {
        let _ = self.suspend();
    }
}

fn screen_mode(enter: bool) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    if enter {
        stdout.write_all(b"\x1b[?1049h\x1b[?25l")?;
        #[cfg(unix)]
        stdout.write_all(b"\x1b[?2004h")?;
    } else {
        #[cfg(unix)]
        stdout.write_all(b"\x1b[?2004l")?;
        stdout.write_all(b"\x1b[0m\x1b[?25h\x1b[?1049l")?;
    }
    stdout.flush()
}

#[cfg(windows)]
mod platform {
    use std::{ffi::c_void, io, mem};

    use super::Event;

    const STD_INPUT_HANDLE: u32 = -10_i32 as u32;
    const STD_OUTPUT_HANDLE: u32 = -11_i32 as u32;
    const PROCESSED_INPUT: u32 = 0x0001;
    const LINE_INPUT: u32 = 0x0002;
    const ECHO_INPUT: u32 = 0x0004;
    const WINDOW_INPUT: u32 = 0x0008;
    const MOUSE_INPUT: u32 = 0x0010;
    const QUICK_EDIT: u32 = 0x0040;
    const EXTENDED_FLAGS: u32 = 0x0080;
    const VIRTUAL_TERMINAL_INPUT: u32 = 0x0200;
    const PROCESSED_OUTPUT: u32 = 0x0001;
    const VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;
    const KEY_EVENT: u16 = 0x0001;
    const WINDOW_BUFFER_SIZE_EVENT: u16 = 0x0004;

    type Handle = *mut c_void;

    #[repr(C)]
    #[derive(Default)]
    struct Coord {
        x: i16,
        y: i16,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ScreenBufferInfo {
        size: Coord,
        cursor: Coord,
        attributes: u16,
        left: i16,
        top: i16,
        right: i16,
        bottom: i16,
        maximum_size: Coord,
    }

    #[repr(C)]
    #[derive(Default)]
    struct KeyRecord {
        down: i32,
        repeat: u16,
        virtual_key: u16,
        scan_code: u16,
        character: u16,
        modifiers: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct InputRecord {
        event_type: u16,
        // KEY_EVENT_RECORD has the same size and alignment as the Win32 union.
        key: KeyRecord,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> Handle;
        fn GetConsoleMode(handle: Handle, mode: *mut u32) -> i32;
        fn SetConsoleMode(handle: Handle, mode: u32) -> i32;
        fn GetConsoleScreenBufferInfo(handle: Handle, info: *mut ScreenBufferInfo) -> i32;
        fn ReadConsoleInputW(
            handle: Handle,
            record: *mut InputRecord,
            count: u32,
            read: *mut u32,
        ) -> i32;
    }

    pub struct Terminal {
        // These are borrowed console handles owned by the process.
        input: usize,
        output: usize,
        input_mode: u32,
        output_mode: u32,
        high_surrogate: Option<u16>,
        repeat: Option<(Event, u16)>,
        size: (u16, u16),
    }

    impl Terminal {
        pub fn new() -> io::Result<Self> {
            // SAFETY: These are the documented standard handle selectors.
            let (input, output) = unsafe {
                (
                    GetStdHandle(STD_INPUT_HANDLE),
                    GetStdHandle(STD_OUTPUT_HANDLE),
                )
            };
            let mut input_mode = 0;
            let mut output_mode = 0;
            // SAFETY: The pointers refer to writable mode values. Win32 checks the handles.
            check(unsafe { GetConsoleMode(input, &mut input_mode) })?;
            check(unsafe { GetConsoleMode(output, &mut output_mode) })?;
            let mut terminal = Self {
                input: input as usize,
                output: output as usize,
                input_mode,
                output_mode,
                high_surrogate: None,
                repeat: None,
                size: (0, 0),
            };
            terminal.size = terminal.size()?;
            Ok(terminal)
        }

        pub fn enter(&mut self) -> io::Result<()> {
            let input_mode = (self.input_mode
                & !(PROCESSED_INPUT
                    | LINE_INPUT
                    | ECHO_INPUT
                    | MOUSE_INPUT
                    | QUICK_EDIT
                    | VIRTUAL_TERMINAL_INPUT))
                | WINDOW_INPUT
                | EXTENDED_FLAGS;
            set_mode(self.input, input_mode)?;
            if let Err(error) = set_mode(
                self.output,
                self.output_mode | PROCESSED_OUTPUT | VIRTUAL_TERMINAL_PROCESSING,
            ) {
                let _ = set_mode(self.input, self.input_mode);
                return Err(error);
            }
            Ok(())
        }

        pub fn leave(&mut self) -> io::Result<()> {
            self.repeat = None;
            self.high_surrogate = None;
            let input = set_mode(self.input, self.input_mode);
            let output = set_mode(self.output, self.output_mode);
            input.and(output)
        }

        pub fn size(&self) -> io::Result<(u16, u16)> {
            let mut info = ScreenBufferInfo::default();
            // SAFETY: The info buffer has the layout and size required by Win32.
            check(unsafe { GetConsoleScreenBufferInfo(self.output as Handle, &mut info) })?;
            let columns = i32::from(info.right) - i32::from(info.left) + 1;
            let rows = i32::from(info.bottom) - i32::from(info.top) + 1;
            Ok((columns.max(1) as u16, rows.max(1) as u16))
        }

        pub fn read_event(&mut self) -> io::Result<Event> {
            if let Some((event, count)) = self.repeat.take() {
                if count > 1 {
                    self.repeat = Some((event.clone(), count - 1));
                }
                return Ok(event);
            }
            loop {
                let mut record = InputRecord::default();
                let mut read = 0;
                // SAFETY: One correctly sized record and a writable count live for the call.
                check(unsafe {
                    ReadConsoleInputW(self.input as Handle, &mut record, 1, &mut read)
                })?;
                if read == 0 {
                    continue;
                }
                if record.event_type == WINDOW_BUFFER_SIZE_EVENT {
                    let size = self.size()?;
                    if mem::replace(&mut self.size, size) != size {
                        return Ok(Event::Resize);
                    }
                } else if record.event_type == KEY_EVENT
                    // Win32 posts Alt+numpad text when Alt is released.
                    && (record.key.down != 0
                        || (record.key.virtual_key == 0x12 && record.key.character != 0))
                    && let Some(event) = self.key(&record.key)
                {
                    if record.key.repeat > 1 {
                        self.repeat = Some((event.clone(), record.key.repeat - 1));
                    }
                    return Ok(event);
                }
            }
        }

        fn key(&mut self, key: &KeyRecord) -> Option<Event> {
            let special = match key.virtual_key {
                0x08 => Some(Event::Backspace),
                0x09 => Some(Event::Tab),
                0x0d => Some(Event::Enter),
                0x1b => Some(Event::Esc),
                0x23 => Some(Event::End),
                0x24 => Some(Event::Home),
                0x25 => Some(Event::Left),
                0x26 => Some(Event::Up),
                0x27 => Some(Event::Right),
                0x28 => Some(Event::Down),
                0x2e => Some(Event::Delete),
                _ => None,
            };
            if special.is_some() {
                self.high_surrogate = None;
                return special;
            }
            if key.character == 0 {
                return None;
            }
            let high = self.high_surrogate.take();
            match key.character {
                0x03 => Some(Event::Interrupt),
                0x08 | 0x7f => Some(Event::Backspace),
                0x09 => Some(Event::Tab),
                0x0a | 0x0d => Some(Event::Enter),
                0x15 => Some(Event::Clear),
                0x1b => Some(Event::Esc),
                value @ 0xd800..=0xdbff => {
                    self.high_surrogate = Some(value);
                    None
                }
                value @ 0xdc00..=0xdfff => {
                    let high = u32::from(high?) - 0xd800;
                    let low = u32::from(value) - 0xdc00;
                    char::from_u32((high << 10) + low + 0x10000).map(Event::Char)
                }
                value => char::from_u32(u32::from(value))
                    .filter(|character| !character.is_control())
                    .map(Event::Char),
            }
        }
    }

    fn check(success: i32) -> io::Result<()> {
        if success != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    fn set_mode(handle: usize, mode: u32) -> io::Result<()> {
        // SAFETY: The mode applies to a borrowed standard console handle.
        check(unsafe { SetConsoleMode(handle as Handle, mode) })
    }
}

#[cfg(unix)]
mod platform {
    use std::{
        fs::File,
        io::{self, Read},
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    use super::Event;

    pub struct Terminal {
        input: File,
        saved_mode: String,
        pending: Option<u8>,
        size: (u16, u16),
        last_size_check: Instant,
    }

    impl Terminal {
        pub fn new() -> io::Result<Self> {
            let input = File::open("/dev/tty")?;
            let saved_mode = stty(&input, &["-g"])?;
            let size = terminal_size(&input)?;
            Ok(Self {
                input,
                saved_mode,
                pending: None,
                size,
                last_size_check: Instant::now(),
            })
        }

        pub fn enter(&mut self) -> io::Result<()> {
            // The timed read separates a standalone Escape from a terminal key sequence.
            stty(&self.input, &["raw", "-echo", "min", "0", "time", "1"]).map(|_| ())
        }

        pub fn leave(&mut self) -> io::Result<()> {
            self.pending = None;
            stty(&self.input, &[&self.saved_mode]).map(|_| ())
        }

        pub fn size(&self) -> io::Result<(u16, u16)> {
            terminal_size(&self.input)
        }

        pub fn read_event(&mut self) -> io::Result<Event> {
            loop {
                if self.last_size_check.elapsed() >= Duration::from_millis(250) {
                    self.last_size_check = Instant::now();
                    let size = self.size()?;
                    if std::mem::replace(&mut self.size, size) != size {
                        return Ok(Event::Resize);
                    }
                }
                let Some(byte) = self.byte()? else {
                    continue;
                };
                let event = match byte {
                    0x03 => Some(Event::Interrupt),
                    0x08 | 0x7f => Some(Event::Backspace),
                    0x09 => Some(Event::Tab),
                    b'\r' | b'\n' => Some(Event::Enter),
                    0x15 => Some(Event::Clear),
                    0x1b => self.escape()?,
                    0x20..=0x7e => Some(Event::Char(char::from(byte))),
                    0xc2..=0xf4 => self.unicode(byte)?.map(Event::Char),
                    _ => None,
                };
                if let Some(event) = event {
                    return Ok(event);
                }
            }
        }

        fn byte(&mut self) -> io::Result<Option<u8>> {
            if let Some(byte) = self.pending.take() {
                return Ok(Some(byte));
            }
            let mut byte = [0];
            loop {
                match self.input.read(&mut byte) {
                    Ok(0) => return Ok(None),
                    Ok(_) => return Ok(Some(byte[0])),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(error) => return Err(error),
                }
            }
        }

        fn escape(&mut self) -> io::Result<Option<Event>> {
            match self.byte()? {
                Some(b'[' | b'O') => {}
                other => {
                    self.pending = other;
                    return Ok(Some(Event::Esc));
                }
            }
            let mut parameters = Vec::new();
            while let Some(byte) = self.byte()? {
                if (0x40..=0x7e).contains(&byte) {
                    return Ok(match (parameters.as_slice(), byte) {
                        (_, b'A') => Some(Event::Up),
                        (_, b'B') => Some(Event::Down),
                        (_, b'C') => Some(Event::Right),
                        (_, b'D') => Some(Event::Left),
                        (_, b'H') | (b"1" | b"7", b'~') => Some(Event::Home),
                        (_, b'F') | (b"4" | b"8", b'~') => Some(Event::End),
                        (b"3", b'~') => Some(Event::Delete),
                        (b"200", b'~') => Some(Event::Paste(self.paste()?)),
                        _ => None,
                    });
                }
                if parameters.len() < 16 {
                    parameters.push(byte);
                }
            }
            Ok(None)
        }

        fn unicode(&mut self, first: u8) -> io::Result<Option<char>> {
            let len = first.leading_ones() as usize;
            let mut codepoint = [0; 4];
            codepoint[0] = first;
            for byte in &mut codepoint[1..len] {
                match self.byte()? {
                    Some(value @ 0x80..=0xbf) => *byte = value,
                    unexpected => {
                        self.pending = unexpected;
                        return Ok(None);
                    }
                }
            }
            Ok(std::str::from_utf8(&codepoint[..len])
                .ok()
                .and_then(|text| text.chars().next())
                .filter(|character| !character.is_control()))
        }

        fn paste(&mut self) -> io::Result<String> {
            const END: &[u8; 6] = b"\x1b[201~";
            const MAX_PASTE_BYTES: usize = 64 * 1024;
            let mut bytes = Vec::new();
            let mut ending = [0; END.len()];
            while let Some(byte) = self.byte()? {
                ending.rotate_left(1);
                ending[END.len() - 1] = byte;
                if bytes.len() < MAX_PASTE_BYTES + END.len() {
                    bytes.push(byte);
                }
                if ending == *END {
                    if bytes.ends_with(END) {
                        bytes.truncate(bytes.len() - END.len());
                    }
                    break;
                }
            }
            bytes.truncate(MAX_PASTE_BYTES);
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        }
    }

    fn stty(input: &File, args: &[&str]) -> io::Result<String> {
        let output = Command::new("stty")
            .args(args)
            .stdin(Stdio::from(input.try_clone()?))
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "stty: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    #[cfg(any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    fn terminal_size(input: &File) -> io::Result<(u16, u16)> {
        use std::{
            ffi::{c_int, c_ulong},
            os::fd::AsRawFd,
        };

        #[cfg(target_os = "linux")]
        const TIOCGWINSZ: c_ulong = 0x5413;
        #[cfg(target_os = "macos")]
        const TIOCGWINSZ: c_ulong = 0x40087468;

        #[repr(C)]
        #[derive(Default)]
        struct WindowSize {
            rows: u16,
            columns: u16,
            pixels_x: u16,
            pixels_y: u16,
        }

        unsafe extern "C" {
            fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
        }

        let mut size = WindowSize::default();
        // SAFETY: TIOCGWINSZ writes a winsize to the supplied pointer for this terminal fd.
        if unsafe { ioctl(input.as_raw_fd(), TIOCGWINSZ, &mut size as *mut WindowSize) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((size.columns.max(1), size.rows.max(1)))
    }

    #[cfg(not(any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")
        )
    )))]
    fn terminal_size(input: &File) -> io::Result<(u16, u16)> {
        let output = stty(input, &["size"])?;
        let mut size = output.split_whitespace().map(str::parse::<u16>);
        match (size.next(), size.next()) {
            (Some(Ok(rows)), Some(Ok(columns))) => Ok((columns.max(1), rows.max(1))),
            _ => Err(io::Error::other("Could not read terminal dimensions")),
        }
    }
}
