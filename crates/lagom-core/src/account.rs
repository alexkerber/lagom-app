use crate::{oauth::Provider, Error, Result};
use std::net::IpAddr;
use zeroize::Zeroizing;

#[cfg(any(target_os = "ios", all(test, target_os = "macos")))]
mod ios_keychain;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    Tls,
    StartTls,
    Plain,
}
impl Security {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Tls => "tls",
            Self::StartTls => "starttls",
            Self::Plain => "plain",
        }
    }
    pub(crate) fn parse(s: &str) -> Result<Self> {
        match s {
            "tls" => Ok(Self::Tls),
            "starttls" => Ok(Self::StartTls),
            "plain" => Ok(Self::Plain),
            _ => Err(Error::Invalid("unknown transport security")),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub security: Security,
    pub username: String,
}
impl ServerConfig {
    pub fn validate(&self) -> Result<()> {
        if self.host.is_empty()
            || self
                .host
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
            || self.port == 0
            || self.username.is_empty()
            || self.username.chars().any(char::is_control)
        {
            return Err(Error::Invalid("invalid server configuration"));
        }
        if self.security == Security::Plain
            && !self.host.eq_ignore_ascii_case("localhost")
            && !self.host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
        {
            return Err(Error::Invalid(
                "unencrypted connections require localhost or a loopback IP",
            ));
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Auth {
    #[default]
    Password,
    OAuth(Provider),
}
impl Auth {
    /// How the account signs in, in the words Settings shows on every platform.
    pub fn kind(self) -> &'static str {
        match self {
            Self::Password => "Email and password",
            Self::OAuth(Provider::Google) => "Google account",
            Self::OAuth(Provider::Microsoft) => "Microsoft account",
        }
    }
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::OAuth(Provider::Google) => "google",
            Self::OAuth(Provider::Microsoft) => "microsoft",
        }
    }
    pub(crate) fn parse(value: &str) -> Result<Self> {
        match value {
            "password" => Ok(Self::Password),
            "google" => Ok(Self::OAuth(Provider::Google)),
            "microsoft" => Ok(Self::OAuth(Provider::Microsoft)),
            _ => Err(Error::Invalid("unknown account authentication")),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    pub auth: Auth,
    pub provider_subject: Option<String>,
    pub credential_key: Option<String>,
    pub display_name: String,
    pub nickname: Option<String>,
    pub email: String,
    pub imap: ServerConfig,
    pub smtp: ServerConfig,
}
impl Account {
    pub fn new(email: String, imap: ServerConfig, smtp: ServerConfig) -> Result<Self> {
        let account = Self {
            id: uuid::Uuid::new_v4().to_string(),
            auth: Auth::Password,
            provider_subject: None,
            credential_key: None,
            display_name: email.clone(),
            nickname: None,
            email,
            imap,
            smtp,
        };
        account.validate()?;
        Ok(account)
    }
    pub fn validate(&self) -> Result<()> {
        if self.id.is_empty()
            || self
                .email
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
            || self.email.parse::<lettre::Address>().is_err()
            || self.display_name.chars().any(char::is_control)
            || self.nickname.as_ref().is_some_and(|s| s.chars().any(char::is_control))
        {
            return Err(Error::Invalid("invalid account"));
        }
        self.imap.validate()?;
        self.smtp.validate()
    }
    pub fn nickname(&self) -> Option<&str> {
        self.nickname.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }
    pub fn label(&self) -> &str {
        self.nickname().unwrap_or(&self.email)
    }
    /// The label for a narrow row: the nickname, else the address, shortened to "start…@domain" when long.
    /// Falls back to the full address when another account in `all` would get the same short label.
    pub fn short_label(&self, all: &[Account]) -> String {
        let short = self.shortened();
        // Another account's short label or its address (a fallback below) would look the same.
        if all.iter().any(|a| a.id != self.id && (a.shortened() == short || a.email == short)) { return self.email.clone(); }
        short
    }
    fn shortened(&self) -> String {
        // shortcut: count characters in the 220 px sidebar with an unread count until rows can measure text width.
        const MAX_CHARS: usize = 16;
        if let Some(name) = self.nickname() { return name.to_owned(); }
        if self.email.chars().count() <= MAX_CHARS { return self.email.clone(); }
        let Some((local, domain)) = self.email.rsplit_once('@') else { return self.email.clone() };
        // Keep at least three characters of the start; a longer domain leaves the row to cut at the end.
        let Some(keep) = MAX_CHARS.checked_sub(domain.chars().count() + 2).filter(|&n| n >= 3) else { return self.email.clone() };
        let start: String = local.chars().take(keep).collect();
        format!("{start}…@{domain}")
    }
    pub fn label_with_email(&self) -> String {
        if self.label() == self.email { self.email.clone() } else { format!("{} · {}", self.label(), self.email) }
    }
    pub fn google_hosted_password(&self) -> bool {
        self.auth == Auth::Password && self.imap.host.eq_ignore_ascii_case(Provider::Google.imap_host())
    }
    /// Can hold Google Calendar and Tasks: signed in with Google, or Gmail with an app password.
    pub fn google(&self) -> bool { self.auth == Auth::OAuth(Provider::Google) || self.google_hosted_password() }
    fn calendar_key(id: &str) -> String { format!("google-{id}") }
    /// The credential for Calendar and Tasks. An app-password account keeps that grant in its own
    /// keychain entry, so it never replaces the mail password.
    pub(crate) fn google_login(&self) -> Self {
        if !self.google_hosted_password() { return self.clone(); }
        Self { auth: Auth::OAuth(Provider::Google), credential_key: Some(Self::calendar_key(&self.id)), ..self.clone() }
    }
    pub(crate) fn with_provider_identity(&self, provider: Provider, email: &str, subject: &str) -> Result<Self> {
        if provider == Provider::Google && (!self.email.eq_ignore_ascii_case(email) || !self.imap.username.eq_ignore_ascii_case(email)) {
            return Err(Error::GoogleAccountMismatch(email.into()));
        }
        if self.provider_subject.as_deref().is_some_and(|saved| saved != subject) {
            return Err(Error::Invalid("The provider returned a different account."));
        }
        let calendar_only = provider == Provider::Google && self.google_hosted_password();
        if !calendar_only && (self.auth != Auth::OAuth(provider) || !self.email.eq_ignore_ascii_case(email)) {
            return Err(Error::Invalid("Sign in with the same email address as this account"));
        }
        Ok(self.clone())
    }
    pub(crate) fn secret_key(&self) -> &str { self.credential_key.as_deref().unwrap_or(&self.id) }
    fn secret_service(key: Option<&str>) -> String {
        let base = std::env::var("LAGOM_KEYCHAIN_SERVICE").unwrap_or_else(|_| "lagom".into());
        match key {
            Some(key) => format!("{base}.{key}"),
            None => base,
        }
    }
    fn secret_entry(id: &str, key: Option<&str>) -> Result<keyring::Entry> {
        keyring::Entry::new(&Self::secret_service(key), id).map_err(|_| Error::Secret)
    }
    pub fn set_password(&self, password: &str) -> Result<()> {
        // iOS: readable only while unlocked, and never moved to another device.
        #[cfg(target_os = "ios")]
        // The entry check keeps keyring's rule against an empty service or account, which read and delete apply.
        return Self::secret_entry(&self.id, self.credential_key.as_deref()).and_then(|_| ios_keychain::write(&Self::secret_service(self.credential_key.as_deref()), &self.id, password.as_bytes())
            .then_some(())
            .ok_or(Error::Secret));
        #[cfg(not(target_os = "ios"))]
        Self::secret_entry(&self.id, self.credential_key.as_deref())?.set_password(password).map_err(|_| Error::Secret)
    }
    pub fn password(&self) -> Result<Zeroizing<String>> {
        let entry = Self::secret_entry(&self.id, self.credential_key.as_deref())?;
        #[cfg(target_os = "ios")]
        if let Some(native) = entry.get_credential().downcast_ref::<keyring::ios::IosCredential>() {
            if let Some(password) = ios_keychain::read(&native.service, &native.account) {
                return Ok(password);
            }
        }
        entry.get_password()
            .map(Zeroizing::new)
            .map_err(|_| Error::Secret)
    }
    /// The keychain answers and holds no such secret; a locked or failing keychain is not "missing".
    pub(crate) fn password_missing(&self) -> bool {
        Self::secret_entry(&self.id, self.credential_key.as_deref()).is_ok_and(|e| matches!(e.get_password(), Err(keyring::Error::NoEntry)))
    }
    /// Ok when the secret is gone, also when it was never there.
    pub fn delete_password(&self) -> Result<()> {
        if self.credential_key.is_some() { self.delete_secret(None)?; }
        if self.auth == Auth::Password { self.delete_secret(Some(&Self::calendar_key(&self.id)))?; }
        self.delete_secret(self.credential_key.as_deref())
    }
    pub(crate) fn delete_secret(&self, key: Option<&str>) -> Result<()> {
        Self::delete_key(&self.id, key)
    }
    pub(crate) fn delete_key(id: &str, key: Option<&str>) -> Result<()> {
        match Self::secret_entry(id, key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => {
                crate::oauth::forget(key.unwrap_or(id));
                Ok(())
            },
            Err(_) => Err(Error::Secret),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_label_keeps_the_domain_and_never_repeats() {
        let (imap, smtp) = crate::presets::servers("a@gmail.com").unwrap();
        let account = |email: &str| { let mut a = Account::new("a@gmail.com".into(), imap.clone(), smtp.clone()).unwrap(); a.email = email.into(); a };
        let short = |email: &str| account(email).short_label(&[]);
        assert_eq!(short("a@gmail.com"), "a@gmail.com");
        assert_eq!(short("firstname.lastname@gmail.com"), "first…@gmail.com");
        assert_eq!(short("firstname.lastname@company.se"), "firs…@company.se");
        // A domain that leaves no room for the start keeps the address whole.
        assert_eq!(short("nora@mail.example.com"), "nora@mail.example.com");
        assert_eq!(short("Åsa.Öberg@företag.example.se"), "Åsa.Öberg@företag.example.se");
        assert_eq!(short("Åsa.Öberg@företag.se"), "Åsa.…@företag.se");
        // Two accounts that would share a short label show their full addresses.
        let (a, b) = (account("nora.berglu@gmail.com"), account("nora.berglu.work@gmail.com"));
        let (a, b) = (Account { id: "a".into(), ..a }, Account { id: "b".into(), ..b });
        let all = [a.clone(), b.clone()];
        assert_eq!(a.short_label(&all), "nora.berglu@gmail.com");
        assert_eq!(b.short_label(&all), "nora.berglu.work@gmail.com");
        // A nickname that reads as another account's address does not hide that account.
        let mut c = Account { id: "c".into(), ..account("c@x.se") };
        c.nickname = Some("nora.berglu@gmail.com".into());
        assert_eq!(c.short_label(&[a.clone(), b.clone(), c.clone()]), "c@x.se");
        let mut named = account("A very long account nickname@x.se");
        named.nickname = Some("A very long account nickname".into());
        assert_eq!(named.short_label(&[]), "A very long account nickname");
    }
    #[test]
    fn plain_is_loopback_only() {
        for host in ["localhost", "LOCALHOST", "127.0.0.1", "::1"] {
            assert!(ServerConfig {
                host: host.into(),
                port: 3143,
                security: Security::Plain,
                username: "test".into()
            }
            .validate()
            .is_ok());
        }
        for host in ["mail.example.com", "localhost.evil", "192.168.1.1", ""] {
            assert!(ServerConfig {
                host: host.into(),
                port: 3143,
                security: Security::Plain,
                username: "test".into()
            }
            .validate()
            .is_err());
        }
    }
    #[test]
    fn invalid_account_addresses_are_rejected() {
        let (imap, smtp) = crate::presets::servers("a@gmail.com").unwrap();
        for email in [
            "@gmail.com",
            "a@",
            "bad address@example.com",
            "a@example.com\r\n",
        ] {
            assert!(Account::new(email.into(), imap.clone(), smtp.clone()).is_err());
        }
    }
    #[test]
    fn calendar_offers_sign_in_for_google_hosted_password_accounts() {
        let (imap, smtp) = crate::presets::servers("a@gmail.com").unwrap();
        let mut account = Account::new("a@work.example".into(), imap, smtp).unwrap();
        assert!(account.google_hosted_password());
        account.imap.host = "other.example".into();
        assert!(!account.google_hosted_password());
        for email in ["a@GMAIL.com", "a@GoogleMail.com"] {
            account.email = email.into();
            assert!(!account.google_hosted_password());
        }
        account.auth = Auth::OAuth(Provider::Google);
        assert!(!account.google_hosted_password());
    }
    #[test]
    fn keychain_contract_with_mock() {
        let entry = keyring::Entry::new_with_credential(Box::new(keyring::mock::MockCredential::default()));
        entry.set_password("test secret").unwrap();
        assert_eq!(entry.get_password().unwrap(), "test secret");
        entry.delete_credential().unwrap();
        assert!(entry.get_password().is_err());
    }
}
