//! JNI bridge between the shared app and Android's document and credential APIs.

use crafting_table_app::{
    FileDrop, FileDropHandler, InputFile, LocalRecord, Platform, PreviewBackHandler,
};
use jni::errors::{Error as JniError, ThrowRuntimeExAndDefault};
use jni::objects::{JByteArray, JClass, JObject, JString};
use jni::refs::Global;
use jni::sys::{jboolean, jint, jlong};
use jni::{Env, EnvUnowned, JValue, JavaVM, jni_sig, jni_str};
use slint::android::AndroidApp;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::BorrowedFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use zeroize::Zeroizing;

type Document = (String, File);
type DocumentResult = Result<Option<Document>, String>;

struct PendingDocument {
    ticket: i64,
    result: SyncSender<DocumentResult>,
}

static NEXT_TICKET: AtomicI64 = AtomicI64::new(1);
static DOCUMENT_REQUEST: Mutex<Option<PendingDocument>> = Mutex::new(None);
static FILE_DROPS: Mutex<Option<FileDropHandler>> = Mutex::new(None);
static PREVIEW_BACK: Mutex<Option<PreviewBackHandler>> = Mutex::new(None);

struct AndroidPlatform {
    vm: JavaVM,
    activity: Global<JObject<'static>>,
    cache_dir: PathBuf,
    files_dir: PathBuf,
}

impl AndroidPlatform {
    fn new(app: &AndroidApp) -> jni::errors::Result<Self> {
        let vm = JavaVM::singleton()?;
        let (activity, cache_dir, files_dir) =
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
                let files = env
                    .call_method(
                        activity,
                        jni_str!("filesPath"),
                        jni_sig!(() -> java.lang.String),
                        &[],
                    )?
                    .l()?;
                let files = env.cast_local::<JString>(files)?.try_to_string(env)?;
                Ok((
                    env.new_global_ref(activity)?,
                    PathBuf::from(cache),
                    PathBuf::from(files),
                ))
            })?;
        Ok(Self {
            vm,
            activity,
            cache_dir,
            files_dir,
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

    fn request_document(&self, name: Option<&str>) -> DocumentResult {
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
                jni_sig!((long, java.lang.String) -> void),
                &[JValue::Long(ticket), JValue::Object(&name)],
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
    fn notify_assistant(&self, update: &str) {
        let _ = self.call("无法显示助手通知。", |env| {
            let update = JString::from_str(env, update)?;
            env.call_method(
                &self.activity,
                jni_str!("notifyAssistant"),
                jni_sig!((java.lang.String) -> void),
                &[JValue::Object(&update)],
            )?
            .v()
        });
    }

    fn enable_assistant_notifications(&self) {
        let _ = self.call("无法打开系统通知设置。", |env| {
            env.call_method(
                &self.activity,
                jni_str!("enableAssistantNotifications"),
                jni_sig!(() -> void),
                &[],
            )?
            .v()
        });
    }

    fn take_assistant_notification_open(&self) -> bool {
        self.call("无法读取系统通知。", |env| {
            env.call_method(
                &self.activity,
                jni_str!("takeAssistantNotificationOpen"),
                jni_sig!(() -> boolean),
                &[],
            )?
            .z()
        })
        .unwrap_or(false)
    }

    fn open_browser(&self, url: &str) -> Result<(), String> {
        let opened = self.call("无法打开系统浏览器。", |env| {
            let url = JString::from_str(env, url)?;
            env.call_method(
                &self.activity,
                jni_str!("openBrowser"),
                jni_sig!((java.lang.String) -> boolean),
                &[JValue::Object(&url)],
            )?
            .z()
        })?;
        if opened {
            Ok(())
        } else {
            Err("无法打开系统浏览器。".into())
        }
    }

    fn load_local(&self, record: LocalRecord) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        self.call("无法读取本机保存的数据。", |env| {
            let name = JString::from_str(env, record.name())?;
            let value = env
                .call_method(
                    &self.activity,
                    jni_str!("loadLocal"),
                    jni_sig!((java.lang.String) -> byte[]),
                    &[JValue::Object(&name)],
                )?
                .l()?;
            if value.is_null() {
                return Ok(None);
            }
            let value = env.cast_local::<JByteArray>(value)?;
            Ok(Some(Zeroizing::new(env.convert_byte_array(&value)?)))
        })
    }

    fn store_local(&self, record: LocalRecord, payload: &[u8]) -> Result<(), String> {
        self.call("无法保存本机数据。", |env| {
            let name = JString::from_str(env, record.name())?;
            let bytes = env.byte_array_from_slice(payload)?;
            env.call_method(
                &self.activity,
                jni_str!("storeLocal"),
                jni_sig!((java.lang.String, byte[]) -> void),
                &[JValue::Object(&name), JValue::Object(&bytes)],
            )?
            .v()
        })
    }

    fn pick_input(&self) -> Result<Option<InputFile>, String> {
        self.request_document(None).map(|picked| {
            picked.map(|(name, file)| InputFile {
                name,
                read: Box::new(file),
            })
        })
    }

    fn set_file_drop_handler(&self, handler: FileDropHandler) {
        if let Ok(mut current) = FILE_DROPS.lock() {
            *current = Some(handler);
        }
    }

    fn set_preview_back_handler(&self, handler: Option<PreviewBackHandler>) {
        let active = handler.is_some();
        if let Ok(mut current) = PREVIEW_BACK.lock() {
            *current = handler;
        }
        let _ = self.call("无法设置预览返回操作。", |env| {
            env.call_method(
                &self.activity,
                jni_str!("setPreviewBackEnabled"),
                jni_sig!((boolean) -> void),
                &[JValue::Bool(active)],
            )?
            .v()
        });
    }

    fn pick_output(&self, name: &str) -> Result<Option<Box<dyn Write + Send>>, String> {
        self.request_document(Some(name))
            .map(|picked| picked.map(|(_, file)| Box::new(file) as Box<dyn Write + Send>))
    }

    fn temporary_file(&self) -> io::Result<File> {
        tempfile::tempfile_in(&self.cache_dir)
    }

    fn image_outbox(&self) -> Option<PathBuf> {
        Some(self.files_dir.join("image-uploads"))
    }
}

fn take_request(ticket: i64) -> Option<PendingDocument> {
    let mut pending = DOCUMENT_REQUEST.lock().ok()?;
    if pending.as_ref()?.ticket == ticket {
        return pending.take();
    }
    None
}

fn read_document<'caller>(
    env: &mut Env<'caller>,
    fd: jint,
    name: &JString<'caller>,
    error: &JString<'caller>,
) -> jni::errors::Result<DocumentResult> {
    Ok(if !error.is_null() {
        Err(error.try_to_string(env)?)
    } else if fd < 0 {
        Ok(None)
    } else {
        // Java keeps its descriptor open until this call returns.
        let descriptor = unsafe { BorrowedFd::borrow_raw(fd) };
        let name = name.try_to_string(env)?;
        descriptor
            .try_clone_to_owned()
            .map(|owned| Some((name, File::from(owned))))
            .map_err(|error| format!("无法打开所选文件 · {error}"))
    })
}

fn file_drop(event: FileDrop) {
    let handler = FILE_DROPS.lock().ok().and_then(|current| current.clone());
    if let Some(handler) = handler {
        handler(event);
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_craftingtable_desk_CraftingTableActivity_dismissPreviewFromBack(
    _env: EnvUnowned<'_>,
    _class: JClass<'_>,
) {
    let handler = PREVIEW_BACK.lock().ok().and_then(|current| current.clone());
    if let Some(handler) = handler {
        handler();
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_craftingtable_desk_CraftingTableActivity_documentDragChanged(
    _env: EnvUnowned<'_>,
    _class: JClass<'_>,
    active: jboolean,
) {
    file_drop(FileDrop::Hover(active));
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_craftingtable_desk_CraftingTableActivity_documentDropStarted(
    _env: EnvUnowned<'_>,
    _class: JClass<'_>,
    ticket: jlong,
) {
    file_drop(FileDrop::Started(ticket));
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_craftingtable_desk_CraftingTableActivity_documentDropResult<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    ticket: jlong,
    fd: jint,
    name: JString<'caller>,
    error: JString<'caller>,
) {
    unowned_env
        .with_env(|env| -> jni::errors::Result<()> {
            let input = read_document(env, fd, &name, &error)?
                .and_then(|document| document.ok_or_else(|| "无法读取拖入的文件。".to_owned()))
                .map(|(name, file)| InputFile {
                    name,
                    read: Box::new(file),
                });
            file_drop(FileDrop::Finished(ticket, input));
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>();
}

#[unsafe(no_mangle)]
extern "system" fn Java_dev_craftingtable_desk_CraftingTableActivity_documentResult<'caller>(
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
            let result = read_document(env, fd, &name, &error)?;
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
    let result = crafting_table_app::run(Arc::new(platform));
    if let Ok(mut handler) = FILE_DROPS.lock() {
        *handler = None;
    }
    if let Ok(mut handler) = PREVIEW_BACK.lock() {
        *handler = None;
    }
    Ok(result?)
}
