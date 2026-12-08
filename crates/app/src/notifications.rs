use windows::{
    Data::Xml::Dom::XmlDocument,
    UI::Notifications::{ToastNotification, ToastNotificationManager},
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    core::{HSTRING, Result},
};

const APP_ID: &str = "dev.craftingtable.desk";
const GROUP: &str = "assistant";

pub(crate) fn show(update: &str) {
    let tag = update
        .chars()
        .filter(char::is_ascii_hexdigit)
        .take(16)
        .collect::<String>();
    if tag.len() != 16 {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("crafting-table-alert".into())
        .spawn(move || {
            if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok() {
                let _ = toast(&tag);
                // This thread owns the matching successful WinRT initialization.
                unsafe { RoUninitialize() };
            }
        });
}

fn toast(tag: &str) -> Result<()> {
    let app = HSTRING::from(APP_ID);
    let tag = HSTRING::from(tag);
    let group = HSTRING::from(GROUP);
    if let Ok(history) = ToastNotificationManager::History()
        && let Ok(notifications) = history.GetHistoryWithId(&app)
        && notifications.into_iter().any(|old| {
            old.Group().is_ok_and(|old_group| old_group == group)
                && old.Tag().is_ok_and(|old_tag| old_tag == tag)
        })
    {
        return Ok(());
    }
    let content = XmlDocument::new()?;
    content.LoadXml(&HSTRING::from(
        r#"<toast><visual><binding template="ToastGeneric"><text>工作台助手</text><text>有一条新进展。打开工作台查看。</text></binding></visual></toast>"#,
    ))?;
    let notification = ToastNotification::CreateToastNotification(&content)?;
    notification.SetTag(&tag)?;
    notification.SetGroup(&group)?;
    ToastNotificationManager::CreateToastNotifierWithId(&app)?.Show(&notification)
}
