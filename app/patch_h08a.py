# -*- coding: utf-8 -*-
"""H-08：token 在磁盘上加密（Windows 用 DPAPI，绑定当前用户）。"""

path = r"crates\nexusd\src\main.rs"
src = open(path, encoding="utf-8").read()

# 1) DPAPI 助手 + 加解密入口
anchor = "/// 访问令牌：NEXUS_TOKEN > 文件 > 随机生成。"
assert anchor in src

helpers = '''/// 加密标记：文件以它开头就是"加密过的"
const ENC_PREFIX: &str = "dpapi:";

/// Windows：用 DPAPI 加密，密钥绑定当前用户，拷走文件也解不开。
#[cfg(windows)]
fn dpapi(protect: bool, data: &[u8]) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CryptProtectData, CryptUnprotectData,
    };
    let mut input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                &mut output,
            )
        }
    };
    if ok == 0 {
        return Err("DPAPI 调用失败".to_string());
    }
    let out = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe { LocalFree(output.pbData as *mut core::ffi::c_void) };
    Ok(out)
}

/// 把 token 变成"落盘形式"。
fn encode_token(token: &str) -> String {
    #[cfg(windows)]
    {
        if let Ok(blob) = dpapi(true, token.as_bytes()) {
            use base64::Engine;
            return format!("{ENC_PREFIX}{}", B64.encode(blob));
        }
    }
    let _ = ENC_PREFIX;
    token.to_string()
}

/// 从落盘形式还原；不是加密格式就原样当明文。
fn decode_token(raw: &str) -> String {
    let raw = raw.trim();
    if let Some(b64) = raw.strip_prefix(ENC_PREFIX) {
        #[cfg(windows)]
        {
            use base64::Engine;
            if let Ok(blob) = B64.decode(b64) {
                if let Ok(plain) = dpapi(false, &blob) {
                    if let Ok(s) = String::from_utf8(plain) {
                        return s;
                    }
                }
            }
            // 换了用户/换了机器解不开：当作没有，让上层重新生成
            return String::new();
        }
        #[cfg(not(windows))]
        {
            return String::new();
        }
    }
    raw.to_string()
}

/// 访问令牌：NEXUS_TOKEN > 文件 > 随机生成。'''
src = src.replace(anchor, helpers, 1)

open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
