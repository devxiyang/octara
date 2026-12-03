//! Color selection, hexadecimal input, and channel bindings for sliders.

use std::{fmt, str::FromStr};

use octara::prelude::*;

use crate::headless::{Control, PopoverState, action::interactive};

/// An sRGB color with eight bits per red, green, blue and alpha channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgba8(pub [u8; 4]);

impl Rgba8 {
    pub const fn new(red: u8, green: u8, blue: u8, alpha: u8) -> Self {
        Self([red, green, blue, alpha])
    }
}

impl From<Rgba8> for Color {
    fn from(color: Rgba8) -> Self {
        let [red, green, blue, alpha] = color.0;
        Self::from_rgba8(red, green, blue, alpha)
    }
}

impl From<Color> for Rgba8 {
    fn from(color: Color) -> Self {
        let color = color.to_rgba8();
        Self::new(color.r, color.g, color.b, color.a)
    }
}

impl fmt::Display for Rgba8 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [red, green, blue, alpha] = self.0;
        write!(f, "#{red:02X}{green:02X}{blue:02X}")?;
        if alpha != 255 {
            write!(f, "{alpha:02X}")?;
        }
        Ok(())
    }
}

/// A hexadecimal color must have three, four, six, or eight ASCII hexadecimal digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidHexColor;

impl fmt::Display for InvalidHexColor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("expected a 3, 4, 6, or 8 digit hexadecimal color")
    }
}

impl std::error::Error for InvalidHexColor {}

impl FromStr for Rgba8 {
    type Err = InvalidHexColor;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim();
        let bytes = text.strip_prefix('#').unwrap_or(text).as_bytes();
        let mut result = [255; 4];
        let hex = |byte: u8| char::from(byte).to_digit(16).map(|value| value as u8).ok_or(InvalidHexColor);
        match bytes.len() {
            3 | 4 => {
                for (target, digit) in result.iter_mut().zip(bytes) {
                    *target = hex(*digit)? * 17;
                }
            }
            6 | 8 => {
                let (pairs, _) = bytes.as_chunks::<2>();
                for (target, [high, low]) in result.iter_mut().zip(pairs) {
                    *target = 16 * hex(*high)? + hex(*low)?;
                }
            }
            _ => return Err(InvalidHexColor),
        }
        Ok(Self(result))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ColorChannel {
    Red,
    Green,
    Blue,
    Alpha,
}

/// Owns editable color parts with an externally writable color value.
#[derive(Clone, Copy)]
pub struct ColorPickerState {
    value: Binding<Rgba8>,
    popup: PopoverState,
}

impl ColorPickerState {
    pub fn new(b: &mut BuildCx<'_>, value: impl Into<Control<Rgba8>>) -> Self {
        Self { value: value.into().bind(b), popup: super::picker_popover(b) }
    }

    pub fn popup(self) -> PopoverState {
        self.popup
    }

    pub fn trigger<C>(self, element: El<C>) -> El<C> {
        super::picker_trigger(self.popup, element)
    }

    pub fn value(self, read: &mut ReadCx<'_>) -> Rgba8 {
        read.get(self.value)
    }

    pub fn set(self, write: &mut WriteCx<'_>, value: Rgba8) {
        write.set_if_changed(self.value, value);
    }

    /// Returns a channel's numeric binding for a slider with a 0–255 range.
    pub fn channel(self, b: &mut BuildCx<'_>, channel: ColorChannel) -> Binding<f64> {
        let index = channel as usize;
        b.binding(
            move |r| f64::from(self.value(r).0[index]),
            move |w, value: f64| {
                if value.is_finite() {
                    let mut color = w.get(self.value);
                    color.0[index] = value.round().clamp(0.0, 255.0) as u8;
                    self.set(w, color);
                }
            },
        )
    }

    pub fn swatch<C>(self, element: El<C>, color: Rgba8) -> El<C> {
        interactive::button(element)
            .checked(bind(move |r| Checked::from(self.value(r) == color)))
            .behavior_first(|behavior| behavior.on_press(move |w| self.set(w, color)))
    }

    /// Configures a text field accepting short and long hexadecimal colors, including alpha.
    /// A valid draft commits on Enter or blur; incomplete input stays available for editing.
    pub fn hex_input(self, b: &mut BuildCx<'_>, element: TextInput) -> TextInput {
        let initial = b.sample(self.value).to_string();
        let draft = b.signal(initial);
        let composing = b.signal(false);
        b.watch(
            move |r| self.value(r),
            move |w, value, previous| {
                if previous.is_some() {
                    w.set_if_changed(draft, value.to_string());
                }
            },
        );
        let commit = move |w: &mut WriteCx<'_>| {
            if !w.get(composing)
                && let Ok(color) = w.with(draft, |text| text.parse::<Rgba8>())
            {
                self.set(w, color);
                let text = w.get(self.value).to_string();
                w.set_if_changed(draft, text);
            }
        };
        element
            .value(draft)
            .observe_composition(composing)
            .submit_on_enter()
            .invalid_when(move |r| r.with(draft, |text| text.parse::<Rgba8>().is_err()))
            .behavior_first(|behavior| {
                behavior
                    .on_input(move |w, text| w.set(draft, text.to_owned()))
                    .on_submit(commit)
                    .on(HandlerKind::Blur, move |w, _| commit(w))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_with_optional_alpha_and_rejects_invalid_digits() {
        assert_eq!("#abc".parse(), Ok(Rgba8::new(170, 187, 204, 255)));
        assert_eq!("#abcd".parse(), Ok(Rgba8::new(170, 187, 204, 221)));
        assert_eq!("#12345678".parse(), Ok(Rgba8::new(18, 52, 86, 120)));
        assert_eq!(Rgba8::new(18, 52, 86, 120).to_string(), "#12345678");
        assert_eq!("#a".parse::<Rgba8>(), Err(InvalidHexColor));
        assert_eq!("#øf".parse::<Rgba8>(), Err(InvalidHexColor));
    }
}
