use crate::ui::Edit;

pub enum Key {
    Edit(Edit),
    Send,
    Quit,
}

#[derive(Default)]
pub struct Input {
    escape: Escape,
    utf8: [u8; 4],
    utf8_len: usize,
    after_return: bool,
}

#[derive(Default)]
enum Escape {
    #[default]
    Text,
    Start,
    Sequence {
        number: u16,
        simple: bool,
    },
}

impl Input {
    pub fn key(&mut self, byte: u8) -> Option<Key> {
        if matches!(byte, 0x03 | 0x04) {
            return Some(Key::Quit);
        }
        let after_return = std::mem::replace(&mut self.after_return, byte == b'\r');
        if byte == 0x1b {
            self.escape = Escape::Start;
            self.utf8_len = 0;
            return None;
        }
        match &mut self.escape {
            Escape::Text => {}
            Escape::Start => {
                self.escape = match byte {
                    b'[' | b'O' => Escape::Sequence {
                        number: 0,
                        simple: true,
                    },
                    _ => Escape::Text,
                };
                return None;
            }
            Escape::Sequence { number, simple } => {
                if (0x40..=0x7e).contains(&byte) {
                    let key = match (*simple, *number, byte) {
                        (true, 0, b'D') => Some(Edit::Left),
                        (true, 0, b'C') => Some(Edit::Right),
                        (true, 0, b'H') | (true, 1 | 7, b'~') => Some(Edit::Home),
                        (true, 0, b'F') | (true, 4 | 8, b'~') => Some(Edit::End),
                        (true, 3, b'~') => Some(Edit::Delete),
                        (true, 5, b'~') => Some(Edit::PageUp),
                        (true, 6, b'~') => Some(Edit::PageDown),
                        _ => None,
                    };
                    self.escape = Escape::Text;
                    return key.map(Key::Edit);
                }
                if byte.is_ascii_digit() {
                    *number = number
                        .saturating_mul(10)
                        .saturating_add((byte - b'0').into());
                } else {
                    *simple = false;
                }
                return None;
            }
        }

        if !(0x80..0xc0).contains(&byte) {
            self.utf8_len = 0;
        }
        match byte {
            b'\r' => Some(Key::Send),
            b'\n' if !after_return => Some(Key::Send),
            0x08 | 0x7f => Some(Key::Edit(Edit::Backspace)),
            0x15 => Some(Key::Edit(Edit::Clear)),
            b' '..=b'~' => Some(Key::Edit(Edit::Insert(char::from(byte)))),
            0xc2..=0xf4 if self.utf8_len == 0 => {
                self.utf8[0] = byte;
                self.utf8_len = 1;
                None
            }
            0x80..=0xbf if self.utf8_len > 0 => {
                self.utf8[self.utf8_len] = byte;
                self.utf8_len += 1;
                match std::str::from_utf8(&self.utf8[..self.utf8_len]) {
                    Ok(text) => {
                        self.utf8_len = 0;
                        text.chars()
                            .next()
                            .filter(|character| !character.is_control())
                            .map(|character| Key::Edit(Edit::Insert(character)))
                    }
                    Err(error) => {
                        if error.error_len().is_some() || self.utf8_len == self.utf8.len() {
                            self.utf8_len = 0;
                        }
                        None
                    }
                }
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_fragmented_keys_and_utf8() {
        let mut input = Input::default();
        assert!(input.key(0x1b).is_none());
        assert!(input.key(b'[').is_none());
        assert!(matches!(input.key(b'D'), Some(Key::Edit(Edit::Left))));
        assert!(input.key(0xc3).is_none());
        assert!(matches!(
            input.key(0xa9),
            Some(Key::Edit(Edit::Insert('é')))
        ));
        assert!(matches!(input.key(b'\r'), Some(Key::Send)));
        assert!(input.key(b'\n').is_none());
        assert!(matches!(input.key(0x03), Some(Key::Quit)));
    }
}
