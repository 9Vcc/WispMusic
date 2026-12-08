//! How a provider's sign-in methods present themselves on its login page.

use gpui::SharedString;
use i18n::t;
use music::SignIn;

/// How a sign-in method is offered and drawn.
pub(crate) trait SignInChoice {
    /// Whether this method is offered to the listener at all.
    fn offered(&self) -> bool;

    /// The tab's label and icon for this method on `slug`'s login page.
    fn tab(&self, slug: &str) -> (SharedString, &'static str);
}

impl SignInChoice for SignIn {
    fn offered(&self) -> bool {
        matches!(
            self,
            SignIn::Default
                | SignIn::Secret
                | SignIn::Qr
                | SignIn::Phone
                | SignIn::Password
                | SignIn::Qq
                | SignIn::WeChat
        )
    }

    fn tab(&self, slug: &str) -> (SharedString, &'static str) {
        match self {
            SignIn::Qr if slug == "kugou" => {
                (t!("login-kugou-method-kugou"), "icons/login-qrcode.svg")
            }
            SignIn::Qr => (t!("login-sign-in-qr"), "icons/login-qrcode.svg"),
            SignIn::Phone => (t!("login-kugou-method-phone"), "icons/login-phone.svg"),
            SignIn::Qq => (t!("login-kugou-method-qq"), "icons/brand-qq.svg"),
            _ => (t!("login-kugou-method-wechat"), "icons/brand-wechat.svg"),
        }
    }
}
