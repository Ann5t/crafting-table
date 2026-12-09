pub(crate) const TERMINAL: &str = "workspace-terminal";
pub(crate) const WINDOWS_TERMINAL: &str = "workspace-windows-terminal";
pub(crate) const CONVERSATION_DIRECTORY: &str = "000000000000000000000001";
pub(crate) const MAX_DIRECTORIES: usize = 8;

pub(crate) fn directory(value: &str) -> Option<(&str, &str)> {
    let (id, name) = value.strip_prefix("workspace:")?.split_once(':')?;
    (id.len() == 24
        && id.bytes().all(|byte| byte.is_ascii_hexdigit())
        && !name.is_empty()
        && name.trim() == name
        && name.chars().count() <= 48
        && !name.chars().any(char::is_control))
    .then_some((id, name))
}
