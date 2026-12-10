use std::{
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

use axum::{body::Body, http::StatusCode, response::Response};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{Client, RequestBuilder, redirect::Policy};
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

use crate::{
    auth,
    error::{Problem, Result},
    storage::{Store, now, write_transaction},
    vault,
};

pub(crate) const CAPABILITY: &str = "chatgpt_plan";
const ISSUER: &str = "https://auth.openai.com";
const RESOURCE: &str = "https://api.openai.com/v1";
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
const PUBLIC_CLIENT: &str = "dynamic_agent_client";
const FILE: &str = "chatgpt-plan.sealed";
const PURPOSE: &[u8] = b"crafting-table/chatgpt-plan/v1";
const LOGIN_TIME: Duration = Duration::from_secs(600);

#[derive(Deserialize, Serialize)]
pub(crate) struct Account {
    pub(crate) generation: String,
    client: String,
    subject: String,
    email: String,
    id_token: Zeroizing<String>,
    access: Zeroizing<String>,
    refresh: Zeroizing<String>,
    expires: f64,
    scopes: String,
    models: Vec<Model>,
    #[serde(default)]
    reauthorize: bool,
}

impl Account {
    pub(crate) fn read(store: &Store) -> Result<Option<Self>> {
        vault::read_sealed(store.provider_vault(), FILE, PURPOSE)
    }

    fn save(&self, store: &Store) -> Result<()> {
        vault::write_sealed(store.provider_vault(), FILE, PURPOSE, self)
    }

    pub(crate) fn ready(&self) -> bool {
        !self.reauthorize && !self.models.is_empty()
    }

    pub(crate) fn model<'a>(&'a self, requested: &'a str) -> Result<&'a str> {
        if requested.is_empty() {
            return self
                .models
                .first()
                .map(|model| model.id.as_str())
                .ok_or_else(no_models);
        }
        if self.models.iter().any(|model| model.id == requested) {
            Ok(requested)
        } else {
            Err(Problem::conflict(
                "当前 ChatGPT 套餐未列出所选模型，请在对话选项中重新选择。",
            ))
        }
    }

    pub(crate) fn supports_effort(&self, model: &str, effort: &str) -> bool {
        self.models
            .iter()
            .any(|entry| entry.id == model && entry.efforts.iter().any(|value| value == effort))
    }
}

#[derive(Deserialize, Serialize)]
struct Model {
    id: String,
    name: String,
    default: bool,
    efforts: Vec<String>,
}

#[derive(Clone)]
struct Attempt {
    id: String,
    state: String,
    nonce: String,
    verifier: Zeroizing<String>,
    redirect: String,
    client: Option<String>,
    subject: Option<String>,
    deadline: Instant,
}

#[derive(Default)]
struct Login {
    attempt: Option<Attempt>,
    phase: &'static str,
}

pub(crate) struct Chatgpt {
    http: Option<Client>,
    issuer: String,
    api: String,
    login: Mutex<Login>,
    // Refresh tokens can rotate. Hold this lock across the exchange and atomic save.
    account: tokio::sync::Mutex<()>,
}

#[derive(Deserialize)]
pub(crate) struct LoginRequest {
    pub(crate) port: u16,
}

#[derive(Deserialize)]
pub(crate) struct Callback {
    state: String,
    code: Option<Zeroizing<String>>,
    client_id: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct Tokens {
    access_token: Zeroizing<String>,
    refresh_token: Option<Zeroizing<String>>,
    id_token: Option<Zeroizing<String>>,
    expires_in: u64,
    scope: Option<String>,
    token_type: String,
}

impl Tokens {
    fn validate<'a>(&'a self, previous_scope: &'a str) -> Result<&'a str> {
        let scope = self.scope.as_deref().unwrap_or(previous_scope);
        if !scope
            .split_ascii_whitespace()
            .any(|value| value == PLAN_SCOPE)
        {
            return Err(Problem::forbidden(
                "此账号尚未允许工作台使用 ChatGPT 套餐额度。",
            ));
        }
        if !self.token_type.eq_ignore_ascii_case("Bearer")
            || !(1..=86_400).contains(&self.expires_in)
            || !visible(&self.access_token, 16_384)
        {
            return Err(invalid_auth());
        }
        Ok(scope)
    }
}

impl Chatgpt {
    pub(crate) fn new(qa: bool) -> Self {
        let fixture = qa
            .then(|| std::env::var("CRAFTING_TABLE_QA_CHATGPT_ORIGIN").ok())
            .flatten()
            .and_then(|value| Url::parse(&value).ok())
            .filter(|url| {
                url.scheme() == "http"
                    && url.host_str() == Some("127.0.0.1")
                    && url.port().is_some()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.path() == "/"
                    && url.query().is_none()
                    && url.fragment().is_none()
            })
            .map(|url| url.origin().ascii_serialization());
        let builder = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(10));
        let proxy = std::env::var("CRAFTING_TABLE_OUTBOUND_PROXY")
            .ok()
            .filter(|value| fixture.is_none() && !value.trim().is_empty());
        let http = match proxy {
            Some(proxy) => {
                reqwest::Proxy::all(proxy).and_then(|proxy| builder.proxy(proxy).build())
            }
            None => builder.build(),
        }
        .ok();
        Self {
            http,
            api: fixture
                .as_ref()
                .map_or_else(|| RESOURCE.to_owned(), |origin| format!("{origin}/v1")),
            issuer: fixture.unwrap_or_else(|| ISSUER.to_owned()),
            login: Mutex::default(),
            account: tokio::sync::Mutex::default(),
        }
    }

    fn http(&self) -> Result<&Client> {
        self.http.as_ref().ok_or_else(unavailable)
    }

    fn login_state(&self) -> Result<MutexGuard<'_, Login>> {
        let mut login = self.login.lock().map_err(|_| unavailable())?;
        if login
            .attempt
            .as_ref()
            .is_some_and(|attempt| attempt.deadline <= Instant::now())
        {
            login.attempt = None;
            login.phase = "expired";
        }
        Ok(login)
    }

    pub(crate) fn status(&self, store: &Store) -> Result<Value> {
        let login = self.login_state()?;
        Ok(snapshot(&login, Account::read(store)?.as_ref()))
    }

    pub(crate) async fn start(&self, store: &Store, port: u16) -> Result<Value> {
        if port == 0 {
            return Err(Problem::bad("ChatGPT 回调端口无效。"));
        }
        let _guard = self.account.lock().await;
        let (host, account) = store
            .run(|store, db| {
                let tx = write_transaction(db)?;
                tx.execute(
                    "INSERT OR IGNORE INTO settings VALUES ('chatgpt_host',?1)",
                    [format!("urn:uuid:{}", Uuid::new_v4())],
                )?;
                let host: String = tx.query_row(
                    "SELECT value FROM settings WHERE key='chatgpt_host'",
                    [],
                    |row| row.get(0),
                )?;
                tx.commit()?;
                Ok((host, Account::read(store)?))
            })
            .await?;
        let attempt = Attempt {
            id: Uuid::new_v4().to_string(),
            state: auth::token::<32>()?,
            verifier: Zeroizing::new(auth::token::<48>()?),
            nonce: auth::token::<32>()?,
            redirect: format!("http://127.0.0.1:{port}/auth/callback"),
            client: account.as_ref().map(|a| a.client.clone()),
            subject: account.as_ref().map(|a| a.subject.clone()),
            deadline: Instant::now() + LOGIN_TIME,
        };
        let challenge = URL_SAFE_NO_PAD.encode(auth::hash(attempt.verifier.as_bytes()));
        let mut url = Url::parse(&format!("{}/api/accounts/authorize", self.issuer))
            .map_err(|_| unavailable())?;
        url.query_pairs_mut().extend_pairs([
            (
                "client_id",
                attempt.client.as_deref().unwrap_or(PUBLIC_CLIENT),
            ),
            ("ext_agent_host_id", &host),
            ("response_type", "code"),
            ("redirect_uri", &attempt.redirect),
            (
                "scope",
                "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct",
            ),
            ("resource", RESOURCE),
            ("state", &attempt.state),
            ("nonce", &attempt.nonce),
            ("code_challenge_method", "S256"),
            ("code_challenge", &challenge),
        ]);
        if attempt.client.is_none() {
            url.query_pairs_mut()
                .append_pair("agent_name_hint", "Crafting Table");
        }
        let mut login = self.login_state()?;
        if login.attempt.is_some() {
            return Err(Problem::conflict("已有 ChatGPT 授权正在进行。"));
        }
        login.attempt = Some(attempt);
        login.phase = "waiting";
        let mut response = snapshot(&login, account.as_ref());
        response["authorization_url"] = json!(url.as_str());
        Ok(response)
    }

    pub(crate) fn cancel(&self, store: &Store, id: &str) -> Result<Value> {
        let mut login = self.login_state()?;
        if login.attempt.as_ref().is_some_and(|a| a.id == id) {
            *login = Login::default();
        }
        Ok(snapshot(&login, Account::read(store)?.as_ref()))
    }

    pub(crate) async fn finish(&self, store: &Store, id: &str, callback: Callback) -> Result<()> {
        let attempt = {
            let mut login = self.login_state()?;
            let attempt = login
                .attempt
                .as_ref()
                .filter(|a| {
                    a.id == id && auth::equal(a.state.as_bytes(), callback.state.as_bytes())
                })
                .ok_or_else(invalid_auth)?;
            if login.phase != "waiting" {
                return Err(invalid_auth());
            }
            let attempt = attempt.clone();
            login.phase = "exchanging";
            attempt
        };
        let result = self.complete(store, attempt, callback).await;
        if result.is_err() {
            let mut login = self.login_state()?;
            if login.attempt.as_ref().is_some_and(|a| a.id == id) {
                login.attempt = None;
                login.phase = "failed";
            }
        }
        result
    }

    async fn complete(&self, store: &Store, attempt: Attempt, callback: Callback) -> Result<()> {
        if callback.error.is_some() {
            return Err(Problem::forbidden("ChatGPT 授权已取消或未获得所需权限。"));
        }
        let code = callback
            .code
            .filter(|code| visible(code, 4096))
            .ok_or_else(invalid_auth)?;
        let client = match (attempt.client.as_deref(), callback.client_id) {
            (Some(saved), None) => saved.to_owned(),
            (Some(saved), Some(issued)) if saved == issued => issued,
            (None, Some(issued)) if visible(&issued, 192) && issued != PUBLIC_CLIENT => issued,
            _ => return Err(invalid_auth()),
        };
        let _guard = self.account.lock().await;
        let tokens = self
            .exchange(&[
                ("grant_type", "authorization_code"),
                ("client_id", &client),
                ("code", &code),
                ("code_verifier", &attempt.verifier),
                ("redirect_uri", &attempt.redirect),
                ("resource", RESOURCE),
            ])
            .await?;
        let scopes = tokens.validate("")?.to_owned();
        let id_token = tokens.id_token.ok_or_else(invalid_auth)?;
        let identity = self.identity(&id_token, &client, &attempt.nonce).await?;
        if attempt
            .subject
            .is_some_and(|subject| subject != identity.sub)
        {
            return Err(invalid_auth());
        }
        let models = self.catalog(&tokens.access_token).await?;
        let account = Account {
            generation: Uuid::new_v4().to_string(),
            client,
            subject: identity.sub,
            email: identity.email.unwrap_or_default(),
            id_token,
            access: tokens.access_token,
            refresh: tokens
                .refresh_token
                .filter(|token| visible(token, 16_384))
                .ok_or_else(invalid_auth)?,
            expires: now() + tokens.expires_in as f64,
            scopes,
            models,
            reauthorize: false,
        };
        let mut login = self.login_state()?;
        if login
            .attempt
            .as_ref()
            .is_none_or(|current| current.id != attempt.id)
        {
            return Err(invalid_auth());
        }
        account.save(store)?;
        *login = Login::default();
        Ok(())
    }

    pub(crate) async fn refresh_catalog(&self, store: &Store) -> Result<Value> {
        let _guard = self.account.lock().await;
        let mut account = Account::read(store)?
            .filter(Account::ready)
            .ok_or_else(sign_in)?;
        self.renew(store, &mut account).await?;
        account.models = self.catalog(&account.access).await?;
        account.save(store)?;
        let login = self.login_state()?;
        Ok(snapshot(&login, Some(&account)))
    }

    pub(crate) async fn end_session(&self, store: &Store) -> Result<Value> {
        let _guard = self.account.lock().await;
        *self.login_state()? = Login::default();
        let Some(mut account) = Account::read(store)? else {
            return self.status(store);
        };
        let mut revoked = account.refresh.is_empty();
        if let Ok(client) = self.http()
            && !revoked
        {
            for attempt in 0..2 {
                let outcome = client
                    .post(format!("{}/api/accounts/oauth/revoke", self.issuer))
                    .form(&[
                        ("client_id", account.client.as_str()),
                        ("token_type_hint", "refresh_token"),
                        ("token", account.refresh.as_str()),
                    ])
                    .timeout(Duration::from_secs(5))
                    .send()
                    .await;
                match outcome {
                    Ok(response) if response.status() == StatusCode::OK => {
                        revoked = true;
                        break;
                    }
                    Ok(response) if !response.status().is_server_error() => break,
                    _ if attempt == 0 => tokio::time::sleep(Duration::from_millis(250)).await,
                    _ => (),
                }
            }
        }
        account.access.zeroize();
        account.refresh.zeroize();
        account.id_token.zeroize();
        account.scopes.clear();
        account.models.clear();
        account.expires = 0.0;
        account.reauthorize = true;
        account.save(store)?;
        let mut status = self.status(store)?;
        status["revocation_unconfirmed"] = json!(!revoked);
        Ok(status)
    }

    async fn exchange(&self, form: &[(&str, &str)]) -> Result<Tokens> {
        let response = self
            .http()?
            .post(format!("{}/api/accounts/oauth/token", self.issuer))
            .form(form)
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|_| unavailable())?;
        if !response.status().is_success() {
            return Err(
                if response.status().is_client_error()
                    && limited_json::<Value>(response, 8192)
                        .await
                        .is_ok_and(|error| error["error"] == "invalid_grant")
                {
                    sign_in()
                } else {
                    unavailable()
                },
            );
        }
        limited_json(response, 64 * 1024).await
    }

    async fn renew(&self, store: &Store, account: &mut Account) -> Result<()> {
        if account.expires > now() + 60.0 {
            return Ok(());
        }
        let tokens = match self
            .exchange(&[
                ("grant_type", "refresh_token"),
                ("client_id", &account.client),
                ("refresh_token", &account.refresh),
                ("resource", RESOURCE),
            ])
            .await
        {
            Ok(tokens) => tokens,
            Err(error) if error.status == StatusCode::UNAUTHORIZED => {
                account.reauthorize = true;
                account.save(store)?;
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        account.scopes = tokens.validate(&account.scopes)?.to_owned();
        account.access = tokens.access_token;
        if let Some(refresh) = tokens.refresh_token {
            if !visible(&refresh, 16_384) {
                return Err(invalid_auth());
            }
            account.refresh = refresh;
        }
        account.expires = now() + tokens.expires_in as f64;
        account.save(store)
    }

    async fn catalog(&self, access: &str) -> Result<Vec<Model>> {
        let body: Value = fetch(
            self.http()?
                .get(format!("{}/models", self.api))
                .bearer_auth(access),
        )
        .await?;
        let items = body["models"].as_array().ok_or_else(no_models)?;
        let mut models: Vec<Model> = Vec::new();
        for item in items
            .iter()
            .filter(|item| item["visibility"] == "list")
            .take(64)
        {
            let Some(id) = item["slug"].as_str().filter(|id| visible(id, 120)) else {
                continue;
            };
            if models.iter().any(|model| model.id == id) {
                continue;
            }
            let name = item["display_name"]
                .as_str()
                .filter(|name| {
                    !name.trim().is_empty()
                        && name.len() <= 160
                        && !name.chars().any(char::is_control)
                })
                .unwrap_or(id);
            let efforts = item["supported_reasoning_levels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|level| level.as_str().or_else(|| level["effort"].as_str()))
                .filter(|value| crate::model_catalog::efforts("codex", id).contains(value))
                .take(8)
                .map(str::to_owned)
                .collect();
            models.push(Model {
                id: id.to_owned(),
                name: name.to_owned(),
                default: models.is_empty(),
                efforts,
            });
        }
        if models.is_empty() {
            return Err(no_models());
        }
        Ok(models)
    }

    async fn identity(&self, token: &str, client: &str, nonce: &str) -> Result<Identity> {
        if !visible(token, 16_384) {
            return Err(invalid_auth());
        }
        let (body, sig) = token.rsplit_once('.').ok_or_else(invalid_auth)?;
        let (header, claims) = body.split_once('.').ok_or_else(invalid_auth)?;
        let header: Value = serde_json::from_slice(&decode(header)?).map_err(|_| invalid_auth())?;
        if header["alg"] != "RS256" || !header["crit"].is_null() {
            return Err(invalid_auth());
        }
        let kid = header["kid"]
            .as_str()
            .filter(|kid| visible(kid, 128))
            .ok_or_else(invalid_auth)?;
        let jwks: Value = fetch(
            self.http()?
                .get(format!("{}/.well-known/jwks.json", self.issuer)),
        )
        .await?;
        let mut keys = jwks["keys"]
            .as_array()
            .ok_or_else(invalid_auth)?
            .iter()
            .filter(|key| {
                key["kid"] == kid
                    && key["kty"] == "RSA"
                    && (key["alg"].is_null() || key["alg"] == "RS256")
                    && (key["use"].is_null() || key["use"] == "sig")
            });
        let key = keys.next().ok_or_else(invalid_auth)?;
        if keys.next().is_some() {
            return Err(invalid_auth());
        }
        let modulus = decode(key["n"].as_str().ok_or_else(invalid_auth)?)?;
        let exponent = decode(key["e"].as_str().ok_or_else(invalid_auth)?)?;
        let rsa = RsaPublicKeyComponents {
            n: modulus.as_slice(),
            e: exponent.as_slice(),
        };
        rsa.verify(&RSA_PKCS1_2048_8192_SHA256, body.as_bytes(), &decode(sig)?)
            .map_err(|_| invalid_auth())?;
        let identity: Identity =
            serde_json::from_slice(&decode(claims)?).map_err(|_| invalid_auth())?;
        let audience = identity.aud.as_str() == Some(client)
            || identity.aud.as_array().is_some_and(|ids| {
                ids.iter().any(|id| id == client)
                    && (ids.len() == 1 || identity.azp.as_deref() == Some(client))
            });
        if identity.iss != self.issuer
            || !audience
            || identity.azp.as_deref().is_some_and(|azp| azp != client)
            || identity.exp <= now()
            || !visible(&identity.sub, 256)
            || !auth::equal(identity.nonce.as_bytes(), nonce.as_bytes())
        {
            return Err(invalid_auth());
        }
        Ok(identity)
    }

    pub(crate) async fn respond(
        &self,
        store: &Store,
        generation: &str,
        model: &str,
        mut request: Value,
    ) -> Result<Response<Body>> {
        let access = {
            let _guard = self.account.lock().await;
            let mut account = Account::read(store)?
                .filter(|account| account.ready() && account.generation == generation)
                .ok_or_else(sign_in)?;
            request["model"] = json!(account.model(model)?);
            if request["reasoning"]["effort"]
                .as_str()
                .is_some_and(|effort| !account.supports_effort(model, effort))
            {
                request
                    .as_object_mut()
                    .ok_or_else(invalid_auth)?
                    .remove("reasoning");
            }
            self.renew(store, &mut account).await?;
            account.access
        };
        request["stream"] = json!(true);
        request["store"] = json!(false);
        let response = self
            .http()?
            .post(format!("{}/responses", self.api))
            .header(
                "User-Agent",
                concat!("Crafting-Table/", env!("CARGO_PKG_VERSION")),
            )
            .bearer_auth(&*access)
            .json(&request)
            .timeout(Duration::from_secs(240))
            .send()
            .await
            .map_err(|_| unavailable())?;
        let status = response.status();
        if !status.is_success() {
            // Keep provider credentials and raw diagnostic bodies out of node responses.
            let body = limited_json::<Value>(response, 16_384)
                .await
                .unwrap_or_default();
            return Err(
                if status == StatusCode::TOO_MANY_REQUESTS
                    || body["error"]["code"] == "subscription_sharing_usage_limit_exceeded"
                {
                    Problem::new(
                        StatusCode::TOO_MANY_REQUESTS,
                        "ChatGPT 套餐目前没有可用额度。",
                    )
                } else if status == StatusCode::UNAUTHORIZED {
                    sign_in()
                } else {
                    Problem::new(status, "本次请求未获 ChatGPT 套餐服务接受。")
                },
            );
        }
        let request_id = response.headers().get("x-request-id").cloned();
        let stream = futures_util::stream::try_unfold(response, |mut response| async move {
            response
                .chunk()
                .await
                .map(|chunk| chunk.map(|data| (data, response)))
        });
        let mut output = Response::new(Body::from_stream(stream));
        output.headers_mut().insert(
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("text/event-stream"),
        );
        if let Some(id) = request_id {
            output.headers_mut().insert("x-request-id", id);
        }
        Ok(output)
    }
}

#[derive(Deserialize)]
struct Identity {
    iss: String,
    sub: String,
    aud: Value,
    azp: Option<String>,
    exp: f64,
    nonce: String,
    email: Option<String>,
}

fn snapshot(login: &Login, account: Option<&Account>) -> Value {
    let ready = account.is_some_and(Account::ready);
    json!({
        "direct": true,
        "worker": if ready { "ready" } else { "signed_out" },
        "phase": if login.phase.is_empty() { "idle" } else { login.phase },
        "code": "",
        "attempt": login.attempt.as_ref().map(|attempt| &attempt.id),
        "registered": account.is_some(),
        "email": account.map(|account| &account.email),
        "models": account.filter(|account| account.ready()).map_or(&[][..], |account| account.models.as_slice()),
    })
}

fn visible(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && value.bytes().all(|byte| byte.is_ascii_graphic())
}

fn decode(value: &str) -> Result<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(value).map_err(|_| invalid_auth())
}

async fn fetch<T: DeserializeOwned>(request: RequestBuilder) -> Result<T> {
    let response = request
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| unavailable())?;
    if !response.status().is_success() {
        return Err(unavailable());
    }
    limited_json(response, 512 * 1024).await
}

async fn limited_json<T: DeserializeOwned>(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<T> {
    let mut body = Zeroizing::new(Vec::new());
    while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
        if body.len().saturating_add(chunk.len()) > limit {
            return Err(unavailable());
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| unavailable())
}

fn invalid_auth() -> Problem {
    Problem::bad("ChatGPT 授权回执无效或已过期。")
}

fn unavailable() -> Problem {
    Problem::new(StatusCode::BAD_GATEWAY, "暂时无法连接 ChatGPT 套餐服务。")
}

fn sign_in() -> Problem {
    Problem::new(StatusCode::UNAUTHORIZED, "请先在设置中授权 ChatGPT 套餐。")
}

fn no_models() -> Problem {
    Problem::conflict("此 ChatGPT 套餐当前未列出可用模型。")
}
