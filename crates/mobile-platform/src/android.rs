//! JNI bridge between the shared app and Android's document and credential APIs.

use antou_app::{InputFile, Platform, Settings};
use jni::errors::{Error as JniError, ThrowRuntimeExAndDefault};
use jni::objects::{JClass, JObject, JString};
use jni::refs::Global;
use jni::sys::{jint, jlong};
use jni::{Env, EnvUnowned, JValue, JavaVM, jni_sig, jni_str};
use slint::android::AndroidApp;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::BorrowedFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};

type Document = (String, File);
type DocumentResult = Result<Option<Document>, String>;

struct PendingDocument {
    ticket: i64,
    result: SyncSender<DocumentResult>,
}

static NEXT_TICKET: AtomicI64 = AtomicI64::new(1);
static DOCUMENT_REQUEST: Mutex<Option<PendingDocument>> = Mutex::new(None);

struct AndroidPlatform {
    vm: JavaVM,
    activity: Global<JObject<'static>>,
    cache_dir: PathBuf,
}

impl AndroidPlatform {
    fn new(app: &AndroidApp) -> jni::errors::Result<Self> {
        let vm = JavaVM::singleton()?;
        let (activity, cache_dir) =
            vm.attach_current_thread_for_scope(|env| -> jni::errors::Result<_> {
                // The activity reference is valid while `app` lives. Clone it so
                // the shared app's background thread owns its reference.
                let raw_activity = app.activity_as_ptr().cast();
                let activity = unsafe { env.as_cast_raw::<Global<JObject>>(&raw_activity)? };
                let activity = &*activity;
                let cache = env
                    .call_method(
                        activity,
                        jni_str!("cachePath"),
                        jni_sig!(() -> java.lang.String),
                        &[],
                    )?
                    .l()?;
                let cache = env.cast_local::<JString>(cache)?.try_to_string(env)?;
                Ok((env.new_global_ref(activity)?, PathBuf::from(cache)))
            })?;
        Ok(Self {
            vm,
            activity,
            cache_dir,
        })
    }

    fn call<T>(
        &self,
        context: &str,
        operation: impl FnOnce(&mut Env<'_>) -> jni::errors::Result<T>,
    ) -> Result<T, String> {
        self.vm
            .attach_current_thread_for_scope(operation)
            .map_err(|error| match error {
                JniError::JavaException | JniError::CaughtJavaException { .. } => {
                    context.to_owned()
                }
                other => format!("{context} · {other}"),
            })
    }

    fn request_document(&self, name: Option<&str>, pdf_only: bool) -> DocumentResult {
        let (send, receive) = mpsc::sync_channel(1);
        let ticket = NEXT_TICKET.fetch_add(1, Ordering::Relaxed);
        {
            let mut pending = DOCUMENT_REQUEST
                .lock()
                .map_err(|_| "系统文件选择器状态不可用。".to_owned())?;
            if pending.is_some() {
                return Err("请先完成当前的文件选择。".to_owned());
            }
            *pending = Some(PendingDocument {
                ticket,
                result: send,
            });
        }
        let launched = self.call("无法打开系统文件选择器。", |env| {
            let name = match name {
                Some(name) => JObject::from(JString::from_str(env, name)?),
                None => JObject::null(),
            };
            env.call_method(
                &self.activity,
                jni_str!("requestDocument"),
                jni_sig!((long, java.lang.String, boolean) -> void),
                &[
                    JValue::Long(ticket),
                    JValue::Object(&name),
                    JValue::Bool(pdf_only),
                ],
            )?
            .v()
        });
        if let Err(error) = launched {
            drop(take_request(ticket));
            return Err(error);
        }
        receive
            .recv()
            .map_err(|_| "系统文件选择器已关闭。".to_owned())?
    }
}

impl Platform for AndroidPlatform {
    fn load_settings(&self) -> Result<Option<Settings>, String> {
        let payload: Option<String> =
            self.call("无法读取已保存的连接设置。", |env| {
                let value = env
                    .call_method(
                        &self.activity,
                        jni_str!("loadSettings"),
                        jni_sig!(() -> java.lang.String),
                        &[],
                    )?
                    .l()?;
                if value.is_null() {
                    return Ok(None);
                }
                Ok(Some(env.cast_local::<JString>(value)?.try_to_string(env)?))
            })?;
        payload
            .map(|json| serde_json::from_str(&json))
            .transpose()
            .map_err(|_| "已保存的连接设置无法解析。".to_owned())
    }

    fn store_settings(&self, settings: Option<&Settings>) -> Result<(), String> {
        let payload = settings
            .map(serde_json::to_string)
            .transpose()
            .map_err(|_| "无法编码连接设置。".to_owned())?;
        self.call("无法保存连接设置。", |env| {
            let payload = match payload {
                Some(payload) => JObject::from(JString::from_str(env, payload)?),
                None => JObject::null(),
            };
            env.call_method(
                &self.activity,
                jni_str!("storeSettings"),
                jni_sig!((java.lang.String) -> void),
                &[JValue::Object(&payload)],
            )?
            .v()
        })
    }

    fn pick_input(&self, pdf_only: bool) -> Result<Option<InputFile>, String> {
        self.request_document(None, pdf_only).map(|picked| {
            picked.map(|(name, file)| InputFile {
                name,
                read: Box::new(file),
            })
        })
    }

    fn pick_output(&self, name: &str) -> Result<Option<Box<dyn Write + Send>>, String> {
        self.request_document(Some(name), false)
            .map(|picked| picked.map(|(_, file)| Box::new(file) as Box<dyn Write + Send>))
    }

    fn temporary_file(&self) -> io::Result<File> {
        tempfile::tempfile_in(&self.cache_dir)
    }
}

fn take_request(ticket: i64) -> Option<PendingDocument> {
    let mut pending = DOCUMENT_REQUEST.lock().ok()?;
    if pending.as_ref()?.ticket == ticket {
        return pending.take();
    }
    None
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_antou_desk_AntouActivity_documentResult<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    ticket: jlong,
    fd: jint,
    name: JString<'caller>,
    error: JString<'caller>,
) {
    let Some(pending) = take_request(ticket) else {
        return;
    };
    unowned_env
        .with_env(|env| -> jni::errors::Result<()> {
            let result = if !error.is_null() {
                Err(error.try_to_string(env)?)
            } else if fd < 0 {
                Ok(None)
            } else {
                // Java keeps this ParcelFileDescriptor open until the call returns.
                // Clone it so Rust can stream after Java closes its copy.
                let descriptor = unsafe { BorrowedFd::borrow_raw(fd) };
                let name = name.try_to_string(env)?;
                descriptor
                    .try_clone_to_owned()
                    .map(|owned| Some((name, File::from(owned))))
                    .map_err(|error| format!("无法打开所选文件 · {error}"))
            };
            let _ = pending.result.send(result);
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>();
}

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    if let Err(error) = run(app) {
        eprintln!("工作台启动失败 · {error}");
    }
}

fn run(app: AndroidApp) -> Result<(), Box<dyn std::error::Error>> {
    let platform = AndroidPlatform::new(&app)?;
    slint::android::init(app)?;
    antou_app::run(Arc::new(platform))?;
    Ok(())
}
