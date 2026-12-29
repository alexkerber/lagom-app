use super::*;
use keyring::credential::{CredentialApi, CredentialBuilderApi};
use tokio::io::{AsyncBufReadExt, BufReader};

#[test]
fn pkce_and_callback_validation() {
    assert_eq!(
        challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
    assert_eq!(
        &*parse_callback("/?code=a%2Bb&state=expected", "expected").unwrap(),
        "a+b"
    );
    assert!(matches!(
        parse_callback("/?error=access_denied&state=s", "s"),
        Err(Error::Cancelled)
    ));
    for target in [
        "/?code=c&state=wrong",
        "/?error=access_denied&state=wrong",
        "/?code=c",
        "/?state=s",
        "/?code=c&state=s&state=s",
        "/other?code=c&state=s",
    ] {
        assert!(parse_callback(target, "s").is_err());
    }
}
fn jwt(payload: &str) -> String {
    format!("header.{}.signature", URL_SAFE_NO_PAD.encode(payload))
}
#[test]
fn jwt_identity() {
    assert_eq!(
        claims(&jwt(r#"{"sub":"fixture-sub","email":"a@gmail.com","name":"Alice","email_verified":true}"#)).unwrap(),
        ("a@gmail.com".into(), "Alice".into(), "fixture-sub".into())
    );
    assert_eq!(
        claims(&jwt(r#"{"sub":"fixture-sub","preferred_username":"a@outlook.com"}"#))
            .unwrap()
            .0,
        "a@outlook.com"
    );
    for token in [
        "invalid".into(),
        "a.%.c".into(),
        jwt("{}"),
        jwt(r#"{"email":"a@gmail.com"}"#),
        jwt(r#"{"sub":"fixture-sub","email":"a@gmail.com","email_verified":false}"#),
        jwt(r#"{"sub":"fixture-sub","email":"a\n@b.com"}"#),
    ] {
        assert!(claims(&token).is_err());
    }
}

// A persistent in-memory keychain for the end-to-end flow; OS credentials are never touched.
#[derive(Debug, Clone, Default)]
struct Memory(Arc<Mutex<HashMap<String, String>>>);
#[derive(Debug)]
struct Credential {
    memory: Memory,
    key: String,
}
impl CredentialApi for Credential {
    fn set_secret(&self, value: &[u8]) -> keyring::Result<()> {
        self.set_password(std::str::from_utf8(value).unwrap())
    }
    fn get_secret(&self) -> keyring::Result<Vec<u8>> {
        self.get_password().map(String::into_bytes)
    }
    fn set_password(&self, value: &str) -> keyring::Result<()> {
        self.memory
            .0
            .lock()
            .unwrap()
            .insert(self.key.clone(), value.into());
        Ok(())
    }
    fn get_password(&self) -> keyring::Result<String> {
        self.memory
            .0
            .lock()
            .unwrap()
            .get(&self.key)
            .cloned()
            .ok_or(keyring::Error::NoEntry)
    }
    fn delete_credential(&self) -> keyring::Result<()> {
        self.memory.0.lock().unwrap().remove(&self.key);
        Ok(())
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn debug_fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("test credential")
    }
}
impl CredentialBuilderApi for Memory {
    fn build(
        &self,
        _: Option<&str>,
        service: &str,
        user: &str,
    ) -> keyring::Result<Box<keyring::credential::Credential>> {
        Ok(Box::new(Credential {
            memory: self.clone(),
            key: format!("{service}/{user}"),
        }))
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
fn memory() -> &'static Memory {
    static MEMORY: OnceLock<Memory> = OnceLock::new();
    MEMORY.get_or_init(|| {
        let memory = Memory::default();
        keyring::set_default_credential_builder(Box::new(memory.clone()));
        memory
    })
}

fn save(signed: SignedIn, existing: Option<&Account>) -> Account {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(dir.path().join("mail.db")).unwrap();
    if let Some(a) = existing { store.save_account(a).unwrap(); }
    store.save_browser_sign_in(signed, existing.map(|a| a.id.as_str())).unwrap()
}

#[tokio::test]
async fn reauthentication_preserves_account_and_rejects_another_identity_before_writing() {
    let memory = memory();
    for provider in [Provider::Google, Provider::Microsoft] {
        let (imap, smtp) = provider.servers("fixture@example.com");
        let mut account = Account::new("fixture@example.com".into(), imap, smtp).unwrap();
        account.auth = Auth::OAuth(provider);
        account.display_name = "Custom label".into();
        account.set_password("old-refresh").unwrap();
        let token = |email: &str| Token {
            scope: None,
            access_token: "new-access".into(), expires_in: 3600, token_type: "Bearer".into(),
            refresh_token: Some("reauth-fixture-refresh".into()),
            id_token: Some(jwt(&serde_json::json!({"sub":"fixture-sub","email": email, "name": "Provider label"}).to_string())),
        };
        let mut wrong = token("other@example.com");
        wrong.refresh_token = Some("must-not-save".into());
        assert!(matches!(complete_sign_in(provider, Some(&account), &mut wrong).await,
            Err(Error::Invalid("Sign in with the same email address as this account") | Error::GoogleAccountMismatch(_))));
        assert_eq!(&*account.password().unwrap(), "old-refresh");
        assert!(!memory.0.lock().unwrap().values().any(|value| value == "must-not-save"));
        assert!(cache(account.secret_key()).lock().await.is_none());
        let mut missing = token(&account.email);
        missing.refresh_token = None;
        assert!(matches!(complete_sign_in(provider, Some(&account), &mut missing).await, Err(Error::ReauthRequired)));
        assert_eq!(&*account.password().unwrap(), "old-refresh");
        let other_provider = if provider == Provider::Google { Provider::Microsoft } else { Provider::Google };
        assert!(complete_sign_in(other_provider, Some(&account), &mut token(&account.email)).await.is_err());
        let signed = complete_sign_in(provider, Some(&account), &mut token("FIXTURE@example.com")).await.unwrap();
        assert_eq!(signed.account.id, account.id);
        let account = save(signed, Some(&account));
        assert_eq!(account.provider_subject.as_deref(), Some("fixture-sub"));
        let mut swapped = token(&account.email);
        swapped.id_token = Some(jwt(r#"{"email":"fixture@example.com","sub":"different"}"#));
        assert!(complete_sign_in(provider, Some(&account), &mut swapped).await.is_err());
        assert_eq!(&*account.password().unwrap(), "reauth-fixture-refresh");
        assert_eq!(cache(account.secret_key()).lock().await.as_ref().unwrap().token.as_str(), "new-access");
        assert_eq!(memory.0.lock().unwrap().values().filter(|value| *value == "reauth-fixture-refresh").count(), 1);
        assert!(complete_sign_in(provider, Some(&account), &mut wrong).await.is_err());
        assert_eq!(&*account.password().unwrap(), "reauth-fixture-refresh");
        assert_eq!(cache(account.secret_key()).lock().await.as_ref().unwrap().token.as_str(), "new-access");
        account.delete_password().unwrap();
    }
}

/// The scopes of an account whose mail signs in with the provider.
fn mail_scope(provider: Provider) -> String {
    let scope = provider.config().scope;
    if provider == Provider::Google { format!("{GOOGLE_MAIL_SCOPE} {scope}") } else { scope }
}

async fn request(
    socket: tokio::net::TcpStream,
) -> (BufReader<tokio::net::TcpStream>, String, String) {
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    let first = line.clone();
    let mut len = 0;
    loop {
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        if line == "\r\n" {
            break;
        }
        if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            len = n.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; len];
    reader.read_exact(&mut body).await.unwrap();
    (reader, first, String::from_utf8(body).unwrap())
}
async fn respond(stream: &mut (impl AsyncWriteExt + Unpin), status: &str, body: &str) {
    stream.write_all(format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
}
#[tokio::test]
async fn browser_loopback_exchange_refresh_rotation_and_revocation() {
    memory();
    let dir = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(dir.path().join("mail.db")).unwrap();
    configure_refresh_store(store.path());
    for provider in [Provider::Google, Provider::Microsoft] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let config = || Config {
            id: "test-id".into(),
            secret: Zeroizing::new(
                if provider == Provider::Google {
                    "test-secret"
                } else {
                    ""
                }
                .into(),
            ),
            auth: format!("{endpoint}/authorize"),
            token: format!("{endpoint}/token"),
            scope: mail_scope(provider),
        };
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let (mut socket, first, _) = request(socket).await;
            let url = Url::parse(&format!(
                "http://localhost{}",
                first.split_whitespace().nth(1).unwrap()
            ))
            .unwrap();
            let params: HashMap<_, _> = url.query_pairs().into_owned().collect();
            assert_eq!(params["code_challenge_method"], "S256");
            assert_eq!(params["client_id"], "test-id");
            let redirect = Url::parse(&params["redirect_uri"]).unwrap();
            assert_eq!(
                redirect.host_str().unwrap(),
                if provider == Provider::Google {
                    "127.0.0.1"
                } else {
                    "localhost"
                }
            );
            respond(&mut socket, "200 OK", "{}").await;
            let mut callback =
                tokio::net::TcpStream::connect(("127.0.0.1", redirect.port().unwrap()))
                    .await
                    .unwrap();
            callback
                .write_all(
                    format!(
                        "GET /?code=test-code&state={} HTTP/1.1\r\nHost: localhost\r\n\r\n",
                        params["state"]
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            let mut response = String::new();
            callback.read_to_string(&mut response).await.unwrap();
            assert!(response.contains("You can close this tab and return to lagom."));
            for n in 0..4 {
                let (socket, _) = listener.accept().await.unwrap();
                let (mut socket, _, form) = request(socket).await;
                let form: HashMap<_, _> = url::form_urlencoded::parse(form.as_bytes())
                    .into_owned()
                    .collect();
                assert_eq!(form["client_id"], "test-id");
                assert_eq!(
                    form.contains_key("client_secret"),
                    provider == Provider::Google
                );
                if n == 0 {
                    assert_eq!(form["grant_type"], "authorization_code");
                    assert_eq!(challenge(&form["code_verifier"]), params["code_challenge"]);
                    assert_eq!(form["redirect_uri"], params["redirect_uri"]);
                    assert_eq!(form["code"], "test-code");
                } else {
                    assert_eq!(form["grant_type"], "refresh_token");
                    assert_eq!(form.contains_key("scope"), provider == Provider::Microsoft);
                    assert_eq!(
                        form["refresh_token"],
                        if n == 1 { "refresh-1" } else { "refresh-2" }
                    );
                }
                if n == 2 {
                    let body = serde_json::json!({"access_token":"wrong-access", "token_type":"Bearer", "expires_in":3600,
                        "refresh_token":"wrong-refresh", "id_token":jwt(r#"{"sub":"different"}"#)}).to_string();
                    respond(&mut socket, "200 OK", &body).await;
                } else if n == 3 {
                    respond(
                        &mut socket,
                        "400 Bad Request",
                        r#"{"error":"invalid_grant","error_description":"secret-must-not-leak"}"#,
                    )
                    .await;
                } else {
                    let body = serde_json::json!({"access_token": format!("access-{n}"), "token_type":"Bearer", "expires_in":3600, "refresh_token":format!("refresh-{}", n+1), "id_token":jwt(r#"{"sub":"fixture-sub","email":"alice@example.com","name":"Alice"}"#)}).to_string();
                    respond(&mut socket, "200 OK", &body).await;
                }
            }
        });
        let signed = sign_in_with(provider, config(), None, |url| {
            let url = url.to_owned();
            tokio::spawn(async move {
                http(Duration::from_secs(3))
                    .unwrap()
                    .get(url)
                    .send()
                    .await
                    .unwrap();
            });
        })
        .await
        .unwrap();
        assert_eq!(signed.email, "alice@example.com");
        assert_eq!(signed.account.auth, Auth::OAuth(provider));
        let account = store.save_browser_sign_in(signed, None).unwrap();
        assert_eq!(&*account.password().unwrap(), "refresh-1");
        assert_eq!(
            &*access_token_with(&account, None, &config())
                .await
                .unwrap(),
            "access-0"
        );
        assert_eq!(
            &*access_token_with(&account, Some("access-0"), &config())
                .await
                .unwrap(),
            "access-1"
        );
        assert_eq!(&*account.password().unwrap(), "refresh-2");
        // A concurrent rejection of the old token reuses the refresh already completed.
        assert_eq!(
            &*access_token_with(&account, Some("access-0"), &config())
                .await
                .unwrap(),
            "access-1"
        );
        cache(account.secret_key())
            .lock()
            .await
            .as_mut()
            .unwrap()
            .expires = Instant::now();
        assert!(matches!(access_token_with(&account, None, &config()).await, Err(Error::ReauthRequired)));
        assert_eq!(&*account.password().unwrap(), "refresh-2");
        let error = access_token_with(&account, None, &config())
            .await
            .unwrap_err();
        assert!(matches!(error, Error::ReauthRequired));
        assert!(!format!("{error:?}").contains("secret-must-not-leak"));
        store.remove_credentials_and_account(&account.id, Account::delete_password).unwrap();
        server.await.unwrap();
    }
}
/// Sign-in on a local fake provider: one stray wrong-state request on 127.0.0.1, then the real callback on `host`.
async fn sign_in_after_a_stray_request(provider: Provider, host: &'static str, email: &'static str) {
    memory();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let config = Config { id: "test-id".into(), secret: Zeroizing::new("test-secret".into()), auth: format!("{endpoint}/authorize"), token: format!("{endpoint}/token"), scope: mail_scope(provider) };
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let (mut socket, first, _) = request(socket).await;
        let url = Url::parse(&format!("http://localhost{}", first.split_whitespace().nth(1).unwrap())).unwrap();
        let params: HashMap<_, _> = url.query_pairs().into_owned().collect();
        respond(&mut socket, "200 OK", "{}").await;
        let port = Url::parse(&params["redirect_uri"]).unwrap().port().unwrap();
        for (to, state, status) in [("127.0.0.1", "wrong", "400 Bad Request"), (host, params["state"].as_str(), "200 OK")] {
            let mut callback = tokio::net::TcpStream::connect((to, port)).await.unwrap();
            callback.write_all(format!("GET /?code=test-code&state={state} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes()).await.unwrap();
            let mut response = String::new();
            callback.read_to_string(&mut response).await.unwrap();
            assert!(response.starts_with(&format!("HTTP/1.1 {status}")), "{response}");
        }
        let (socket, _) = listener.accept().await.unwrap();
        let (mut socket, _, form) = request(socket).await;
        assert!(form.contains("code=test-code"), "{form}");
        let body = serde_json::json!({"access_token": "access", "token_type": "Bearer", "expires_in": 3600, "refresh_token": "refresh", "id_token": jwt(&format!(r#"{{"sub":"fixture-sub","email":"{email}"}}"#))}).to_string();
        respond(&mut socket, "200 OK", &body).await;
    });
    let signed = sign_in_with(provider, config, None, |url| {
        let url = url.to_owned();
        tokio::spawn(async move { http(Duration::from_secs(3)).unwrap().get(url).send().await.unwrap(); });
    }).await.unwrap();
    assert_eq!(signed.email, email);
    signed.account.delete_password().unwrap();
    forget(&signed.account.id);
    server.await.unwrap();
}
#[tokio::test]
async fn a_wrong_state_request_does_not_end_sign_in() {
    sign_in_after_a_stray_request(Provider::Google, "127.0.0.1", "stray-google@example.com").await;
}
#[tokio::test]
async fn microsoft_localhost_callback_is_accepted_on_ipv6_loopback() {
    // Without IPv6 loopback on this machine, sign-in runs on IPv4 alone.
    let host = if std::net::TcpListener::bind("[::1]:0").is_ok() { "::1" } else { "127.0.0.1" };
    sign_in_after_a_stray_request(Provider::Microsoft, host, "stray-microsoft@example.com").await;
}
#[tokio::test]
async fn dropping_sign_in_closes_the_listener() {
    let mut redirect = None;
    let mut config = Provider::Google.config();
    config.id = "test".into();
    let mut flow = Box::pin(sign_in_with(Provider::Google, config, None, |url| {
        redirect = Url::parse(url)
            .unwrap()
            .query_pairs()
            .find(|(k, _)| k == "redirect_uri")
            .map(|(_, v)| v.into_owned());
    }));
    assert!(tokio::time::timeout(Duration::from_millis(30), &mut flow)
        .await
        .is_err());
    drop(flow);
    let redirect = Url::parse(&redirect.unwrap()).unwrap();
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", redirect.port().unwrap()))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn calendar_granular_consent_preserves_mail_and_saves_only_granted_scopes() {
    memory();
    let (imap, smtp) = Provider::Google.servers("fixture@example.com");
    let mut account = Account::new("fixture@example.com".into(), imap, smtp).unwrap();
    account.auth = Auth::OAuth(Provider::Google);
    account.set_password("original-fixture").unwrap();
    let mut token = Token {
        access_token: "fixture-access".into(), expires_in: 3600, token_type: "Bearer".into(),
        refresh_token: Some("replacement-fixture".into()), id_token: Some(jwt(r#"{"sub":"fixture-sub","email":"fixture@example.com"}"#)),
        scope: Some(GOOGLE_CALENDAR_SCOPES.into()),
    };
    assert!(complete_sign_in(Provider::Google, Some(&account), &mut token).await.is_err());
    assert_eq!(&*account.password().unwrap(), "original-fixture");
    assert!(cache(account.secret_key()).lock().await.is_none());
    token.scope = Some("https://mail.google.com/ https://www.googleapis.com/auth/calendar.events".into());
    let signed = complete_sign_in(Provider::Google, Some(&account), &mut token).await.unwrap();
    assert_eq!(signed.scopes, token.scope.as_deref().unwrap());
    assert!(!calendar_allowed(&signed.scopes));
    let account = save(signed, Some(&account));
    assert_eq!(&*account.password().unwrap(), "replacement-fixture");
    assert!(calendar_allowed(GOOGLE_CALENDAR_SCOPES));
    assert!(!calendar_allowed("https://www.googleapis.com/auth/calendar.events.extra https://www.googleapis.com/auth/calendar.calendarlist.readonly"));
    account.delete_password().unwrap();
}

#[tokio::test]
async fn calendar_consent_requests_full_scopes_and_existing_identity_hint() {
    let (imap, smtp) = Provider::Google.servers("fixture@example.com");
    let mut account = Account::new("fixture@example.com".into(), imap, smtp).unwrap();
    account.auth = Auth::OAuth(Provider::Google);
    let mut config = Provider::Google.config();
    assert!(!has_scope(&config.scope, GOOGLE_MAIL_SCOPE), "no new sign-in asks for the restricted mail scope");
    config.scope = google_scope(&config, &account);
    config.id = "fixture-id".into();
    let mut observed = None;
    let mut flow = Box::pin(sign_in_with(Provider::Google, config, Some(&account), |url| { observed = Some(url.to_string()); }));
    assert!(tokio::time::timeout(Duration::from_millis(30), &mut flow).await.is_err());
    drop(flow);
    let url = Url::parse(&observed.unwrap()).unwrap();
    let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(query["login_hint"], account.email);
    assert_eq!(query["prompt"], "consent");
    assert!(!query.contains_key("include_granted_scopes"));
    assert!(has_scope(&query["scope"], "https://mail.google.com/"));
    for scope in GOOGLE_CALENDAR_SCOPES.split_whitespace() { assert!(has_scope(&query["scope"], scope)); }
}

#[test]
fn a_later_sign_in_replaces_the_full_calendar_scope() {
    let requested = Provider::Google.config().scope;
    let held = "https://mail.google.com/ https://www.googleapis.com/auth/calendar https://www.googleapis.com/auth/calendar.readonly https://example.test/extra";
    let scope = keep_held_scopes(&requested, held);
    assert!(!has_scope(&scope, "https://www.googleapis.com/auth/calendar"));
    assert!(!has_scope(&scope, "https://www.googleapis.com/auth/calendar.readonly"));
    assert!(has_scope(&scope, "https://example.test/extra"));
    for s in GOOGLE_CALENDAR_SCOPES.split_whitespace() { assert!(has_scope(&scope, s)); }
    assert!(calendar_allowed(&scope));
}

#[test]
fn mobile_redirects_follow_each_provider() {
    assert_eq!(
        mobile_redirect(Provider::Google, "123-abc.apps.googleusercontent.com", "com.example.app").unwrap(),
        "com.googleusercontent.apps.123-abc:/oauth2redirect"
    );
    assert_eq!(
        mobile_redirect(Provider::Microsoft, "00000000-0000-0000-0000-000000000000", "com.example.app").unwrap(),
        "msauth.com.example.app://auth"
    );
    for id in ["", "123-abc", "a b.apps.googleusercontent.com", "a/b.apps.googleusercontent.com"] {
        assert!(mobile_redirect(Provider::Google, id, "com.example.app").is_err(), "{id}");
    }
    assert!(mobile_redirect(Provider::Microsoft, "id", "bad app").is_err());
}

fn mobile_config(endpoint: &str) -> Config {
    Config {
        id: "123-abc.apps.googleusercontent.com".into(),
        secret: Zeroizing::new(String::new()),
        auth: format!("{endpoint}/authorize"),
        token: format!("{endpoint}/token"),
        scope: Provider::Google.config().scope,
    }
}

#[test]
fn mobile_redirect_needs_our_uri_and_the_pending_state() {
    for (provider, redirect) in [
        (Provider::Google, "com.googleusercontent.apps.123-abc:/oauth2redirect"),
        (Provider::Microsoft, "msauth.com.example.app://auth"),
    ] {
        let (url, pending) = begin_with(provider, mobile_config("https://provider.example"), redirect.into(), None).unwrap();
        let params: HashMap<_, _> = Url::parse(&url).unwrap().query_pairs().into_owned().collect();
        assert_eq!(params["redirect_uri"], redirect);
        assert_eq!(params["response_type"], "code");
        assert_eq!(params["code_challenge_method"], "S256");
        assert_eq!(params["code_challenge"], challenge(&pending.verifier));
        assert_eq!(params["state"], pending.state);
        assert!(!url.contains(pending.verifier.as_str()));
        let scheme = redirect.split(':').next().unwrap();
        assert_eq!(pending.scheme(), scheme);
        let state = &pending.state;
        assert_eq!(&*pending.code(&format!("{redirect}?code=a%2Bb&state={state}")).unwrap(), "a+b");
        assert!(matches!(pending.code(&format!("{redirect}?error=access_denied&state={state}")), Err(Error::Cancelled)));
        // Ours, though it carries no code: it ends the sign-in with an error.
        assert!(pending.accepts(&format!("{redirect}?state={state}")));
        if provider == Provider::Microsoft {
            assert!(pending.accepts(&format!("{redirect}/?code=c&state={state}")));
        }
        for stray in [
            format!("{redirect}?code=c&state=wrong"),
            format!("{redirect}?code=c"),
            format!("{redirect}?code=c&state={state}&state={state}"),
            format!("{redirect}?error=access_denied&state=wrong"),
            format!("https://evil.example/oauth2redirect?code=c&state={state}"),
            format!("other.scheme:/oauth2redirect?code=c&state={state}"),
            format!("{redirect}/other?code=c&state={state}"),
            format!("{scheme}://evil.example/oauth2redirect?code=c&state={state}"),
            format!("{scheme}://user@auth?code=c&state={state}"),
            format!("{scheme}://auth:123?code=c&state={state}"),
            format!("{redirect}//?code=c&state={state}"),
            "not a url".into(),
            String::new(),
        ] {
            assert!(!pending.accepts(&stray), "{stray}");
            assert!(pending.code(&stray).is_err(), "{stray}");
        }
    }
}

#[tokio::test]
async fn mobile_sign_in_exchanges_the_code_with_its_verifier_and_no_secret() {
    memory();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let redirect = "com.googleusercontent.apps.123-abc:/oauth2redirect";
    let (url, pending) = begin_with(
        Provider::Google,
        Config { scope: mail_scope(Provider::Google), ..mobile_config(&format!("http://{}", listener.local_addr().unwrap())) },
        redirect.into(),
        None,
    )
    .unwrap();
    let params: HashMap<_, _> = Url::parse(&url).unwrap().query_pairs().into_owned().collect();
    let expected_scopes = mail_scope(Provider::Google);
    assert_eq!(params["scope"], expected_scopes);
    let callback = format!("{redirect}?state={}&code=mobile-code", params["state"]);
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let (mut socket, _, form) = request(socket).await;
        let form: HashMap<_, _> = url::form_urlencoded::parse(form.as_bytes()).into_owned().collect();
        assert_eq!(form["grant_type"], "authorization_code");
        assert_eq!(form["code"], "mobile-code");
        assert_eq!(form["redirect_uri"], redirect);
        assert_eq!(form["client_id"], "123-abc.apps.googleusercontent.com");
        assert_eq!(challenge(&form["code_verifier"]), params["code_challenge"]);
        assert!(!form.contains_key("client_secret"));
        let body = serde_json::json!({"access_token":"mobile-access", "token_type":"Bearer", "expires_in":3600, "refresh_token":"mobile-refresh", "id_token":jwt(r#"{"sub":"fixture-sub","email":"mobile@example.com","name":"Mobile"}"#)}).to_string();
        respond(&mut socket, "200 OK", &body).await;
    });
    let signed = finish(pending, &callback).await.unwrap();
    server.await.unwrap();
    assert_eq!(signed.email, "mobile@example.com");
    assert_eq!(signed.account.auth, Auth::OAuth(Provider::Google));
    assert_eq!(signed.scopes, expected_scopes);
    let account = save(signed, None);
    assert_eq!(&*account.password().unwrap(), "mobile-refresh");
    account.delete_password().unwrap();
}

#[tokio::test]
async fn mobile_calendar_grant_needs_google_hints_the_account_and_keeps_its_identity() {
    memory();
    let (imap, smtp) = Provider::Google.servers("grant@example.com");
    let account = Account::new("grant@example.com".into(), imap, smtp).unwrap();
    account.set_password("app-password").unwrap();
    let redirect = "com.googleusercontent.apps.123-abc:/oauth2redirect";
    for (email, ok) in [("other@example.com", false), ("grant@example.com", true)] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = mobile_config(&format!("http://{}", listener.local_addr().unwrap()));
        let (url, pending) = begin_with(Provider::Google, config, redirect.into(), Some(account.clone())).unwrap();
        assert_eq!(pending.account().map(|a| a.id.as_str()), Some(account.id.as_str()));
        let params: HashMap<_, _> = Url::parse(&url).unwrap().query_pairs().into_owned().collect();
        assert_eq!(params["login_hint"], "grant@example.com");
        assert!(calendar_allowed(&params["scope"]) && !has_scope(&params["scope"], GOOGLE_MAIL_SCOPE));
        let callback = format!("{redirect}?state={}&code=grant-code", params["state"]);
        let id_token = jwt(&format!(r#"{{"sub":"fixture-sub","email":"{email}"}}"#));
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let (mut socket, _, _) = request(socket).await;
            let body = serde_json::json!({"access_token":"grant-access", "token_type":"Bearer", "expires_in":3600, "refresh_token":"grant-refresh", "id_token":id_token}).to_string();
            respond(&mut socket, "200 OK", &body).await;
        });
        let result = finish(pending, &callback).await;
        server.await.unwrap();
        assert_eq!(result.is_ok(), ok, "{email}");
        if let Ok(signed) = result {
            assert_eq!(signed.account.id, account.id);
            assert!(calendar_allowed(&signed.scopes));
            let saved = save(signed, Some(&account));
            assert_eq!((&saved.auth, &saved.imap, &saved.smtp), (&Auth::Password, &account.imap, &account.smtp));
            assert_eq!(&*saved.google_login().password().unwrap(), "grant-refresh");
            assert_eq!(&*access_token_with(&saved.google_login(), None, &mobile_config("http://127.0.0.1:1")).await.unwrap(), "grant-access");
        } else {
            assert!(account.google_login().password().is_err(), "another account's grant is never kept");
        }
        assert_eq!(&*account.password().unwrap(), "app-password", "the grant leaves the mail password alone");
    }
    account.delete_password().unwrap();
}

#[test]
fn a_new_gmail_account_needs_an_app_password() {
    assert!(matches!(begin(Provider::Google), Err(Error::Invalid("Gmail needs an app password"))));
    assert!(mail_sign_in(Provider::Microsoft).is_ok());
}

#[tokio::test]
async fn an_app_password_accounts_grant_can_be_replaced_dropped_and_removed() {
    memory();
    let dir = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(dir.path().join("mail.db")).unwrap();
    let (imap, smtp) = Provider::Google.servers("app@example.com");
    let account = Account::new("app@example.com".into(), imap, smtp).unwrap();
    store.save_password_account(&account, "app-password").unwrap();
    let token = |subject: &str, refresh: &str, scope: &str| Token {
        access_token: format!("{refresh}-access"), expires_in: 3600, token_type: "Bearer".into(), refresh_token: Some(refresh.into()),
        id_token: Some(jwt(&serde_json::json!({"sub": subject, "email": "app@example.com"}).to_string())), scope: Some(scope.into()),
    };
    let grant = |account: Account, mut token: Token| async move { complete_sign_in(Provider::Google, Some(&account), &mut token).await };
    assert!(matches!(grant(account.clone(), token("one", "none", "openid email")).await, Err(Error::CalendarConsent)));
    let signed = grant(account.clone(), token("one", "first", GOOGLE_CALENDAR_SCOPES)).await.unwrap();
    let mut moved = account.clone();
    moved.imap.host = "imap.example.com".into();
    store.save_account(&moved).unwrap();
    assert!(store.save_browser_sign_in(signed, Some(&account.id)).is_err(), "the account left Gmail during the sign-in");
    store.save_account(&account).unwrap();
    let saved = store.save_browser_sign_in(grant(account.clone(), token("one", "first", GOOGLE_CALENDAR_SCOPES)).await.unwrap(), Some(&account.id)).unwrap();
    assert_eq!(store.accounts().unwrap(), [saved.clone()]);
    assert_eq!(store.account_scopes(&account.id).unwrap(), GOOGLE_CALENDAR_SCOPES);
    assert!(grant(saved.clone(), token("two", "swapped", GOOGLE_CALENDAR_SCOPES)).await.is_err(), "another Google account");
    let login = saved.google_login();
    let rotate = |old, refresh| crate::store::Store::persist_rotated_token(store.path(), &login, old, refresh).unwrap();
    rotate("first", "rotated");
    rotate("first", "late");
    assert_eq!(&*login.password().unwrap(), "rotated");

    // A late refusal of an older grant leaves a new one alone. A refused refresh empties the cache, and a
    // refreshed token that Google refuses too is no reason to keep the grant.
    assert!(store.drop_google_grant(&account.id).unwrap());
    assert_eq!(store.account_scopes(&account.id).unwrap(), GOOGLE_CALENDAR_SCOPES);
    cache(login.secret_key()).lock().await.as_mut().unwrap().signed_in = false;
    assert!(store.drop_google_grant(&account.id).unwrap());
    assert_eq!(store.account_scopes(&account.id).unwrap(), "");
    rotate("rotated", "late");
    assert!(login.password().is_err(), "a late refresh does not bring the dropped grant back");
    assert_eq!(&*saved.password().unwrap(), "app-password");

    store.save_browser_sign_in(grant(saved.clone(), token("one", "again", GOOGLE_TASKS_SCOPE)).await.unwrap(), Some(&account.id)).unwrap();
    assert_eq!(&*login.password().unwrap(), "again");
    assert!(!login.password_missing());
    login.delete_secret(login.credential_key.as_deref()).unwrap();
    assert!(login.password_missing(), "a lost secret asks for a new grant");
    login.set_password("again").unwrap();
    store.remove_credentials_and_account(&account.id, Account::delete_password).unwrap();
    assert!(login.password().is_err() && saved.password().is_err(), "removal deletes both secrets");

    let mut google = account.clone();
    google.auth = Auth::OAuth(Provider::Google);
    store.save_account(&google).unwrap();
    assert!(!store.drop_google_grant(&google.id).unwrap(), "its mail needs Google too");
}
