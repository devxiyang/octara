use octara::prelude::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EditorKeymap {
    #[default]
    Standard,
    Emacs,
    Vim,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct EditorKeys {
    insert: bool,
    delete_pending: bool,
}

pub(super) enum KeyAction {
    Command(EditorCommand),
    DeleteLine,
    OpenLine,
    Consume,
    Pass,
}

impl EditorKeys {
    pub fn insert(self) -> bool {
        self.insert
    }

    pub fn action(&mut self, map: EditorKeymap, event: &KeyEvent) -> KeyAction {
        use EditorCommand::*;
        use KeyAction::*;
        if map == EditorKeymap::Emacs && event.modifiers == Modifiers::CTRL {
            return match event.key {
                Key::Char('a') => Command(MoveLineStart),
                Key::Char('e') => Command(MoveLineEnd),
                Key::Char('k') => Command(DeleteToLineEnd),
                Key::Char('u') => Command(DeleteToLineStart),
                Key::Char('w') => Command(DeleteWordBackward),
                _ => Pass,
            };
        }
        if map != EditorKeymap::Vim || !event.modifiers.is_empty() {
            self.delete_pending = false;
            return Pass;
        }
        if event.key == Key::Escape {
            self.insert = false;
            self.delete_pending = false;
            return Consume;
        }
        if self.insert {
            return Pass;
        }
        let deleting = std::mem::take(&mut self.delete_pending);
        match event.key {
            Key::Char('h') => Command(MoveLeft),
            Key::Char('j') => Command(MoveDown),
            Key::Char('k') => Command(MoveUp),
            Key::Char('l') => Command(MoveRight),
            Key::Char('w') => Command(MoveWordRight),
            Key::Char('b') => Command(MoveWordLeft),
            Key::Char('0') => Command(MoveLineStart),
            Key::Char('$') => Command(MoveLineEnd),
            Key::Char('x') => Command(DeleteForward),
            Key::Char('u') => Command(Undo),
            Key::Char('d') if deleting => DeleteLine,
            Key::Char('d') => {
                self.delete_pending = true;
                Consume
            }
            Key::Char('i') => {
                self.insert = true;
                Consume
            }
            Key::Char('a') => {
                self.insert = true;
                Command(MoveRight)
            }
            Key::Char('o') => {
                self.insert = true;
                OpenLine
            }
            Key::Char(_) | Key::Space => Consume,
            _ => Pass,
        }
    }
}
