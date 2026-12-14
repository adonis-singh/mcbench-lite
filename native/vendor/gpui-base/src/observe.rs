//! Inert element observation traits (test-support removed).
use gpui::{Element, Hitbox, InteractiveElement, IntoElement, SharedString};

#[doc(hidden)]
pub type ObservedElement<E> = E;

pub trait TestSupportExt:
    Element<PrepaintState = Option<Hitbox>> + InteractiveElement + Sized
{
    fn test_support(self) -> ObservedElement<Self> {
        self
    }
}
impl<E: Element<PrepaintState = Option<Hitbox>> + InteractiveElement> TestSupportExt for E {}

#[doc(hidden)]
pub type ObservedTextElement<E> = E;

pub trait TestTextExt: IntoElement + Sized {
    fn test_text(self, text: impl Into<SharedString>) -> ObservedTextElement<Self::Element> {
        let _ = text;
        self.into_element()
    }

    fn test_alt_text(self, text: impl Into<SharedString>) -> ObservedTextElement<Self::Element> {
        let _ = text;
        self.into_element()
    }
}
impl<E: IntoElement> TestTextExt for E {}
