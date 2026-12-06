use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
};

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

use crate::{
    auth,
    error::{Problem, Result},
    storage::{Store, select, write_transaction},
};

pub(crate) const PROVIDERS: [&str; 2] = ["deepseek", "minimax"];
const SEALED: &str = "connections.sealed";
const MASTER: &str = "master.key";
const VERSION: u8 = 1;
const NONCE: usize = 12;
const MAX_FILE: u64 = 64 * 1024;
const PURPOSE: &[u8] = b"crafting-table/provider-connections/v1";

#[derive(Default, Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct Vault {
    entries: BTreeMap<String, Entry>,
}

#[derive(Deserialize, Serialize)]
struct Entry {
    key: Zeroizing<String>,
    devices: BTreeMap<String, Option<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Edit {
    key: Option<Zeroizing<String>>,
    devices: Option<Vec<String>>,
}

#[derive(Serialize)]
pub(crate) struct Status {
    configured: bool,
    devices: Vec<String>,
}

#[derive(Serialize)]
pub(crate) struct Dispatch {
    provider: String,
    key: Zeroizing<String>,
}

impl Vault {
    pub(crate) fn read(path: &Path) -> Result<Self> {
        if !check_directory(path)? {
            return Ok(Self::default());
        }
        let Some(mut bytes) = read_private(&path.join(SEALED))? else {
            return Ok(Self::default());
        };
        let Some((version, bytes)) = bytes.split_first_mut() else {
            return Err(invalid_vault());
        };
        if *version != VERSION {
            return Err(invalid_vault());
        }
        let Some((nonce, data)) = bytes.split_first_chunk_mut::<NONCE>() else {
            return Err(invalid_vault());
        };
        let key = master_key(path, false)?;
        let cipher = cipher(&key)?;
        let plaintext = cipher
            .open_in_place(
                Nonce::assume_unique_for_key(*nonce),
                Aad::from(PURPOSE),
                data,
            )
            .map_err(|_| invalid_vault())?;
        serde_json::from_slice(plaintext).map_err(|_| invalid_vault())
    }

    fn write(&self, path: &Path) -> Result<()> {
        auth::private_dir(path)?;
        if !check_directory(path)? {
            return Err(invalid_vault());
        }
        let key = master_key(path, true)?;
        let cipher = cipher(&key)?;
        let mut nonce = [0; NONCE];
        getrandom::fill(&mut nonce).map_err(Problem::internal)?;
        let mut data = Zeroizing::new(serde_json::to_vec(self).map_err(|_| invalid_vault())?);
        cipher
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(PURPOSE),
                &mut *data,
            )
            .map_err(|_| invalid_vault())?;
        let mut temporary = NamedTempFile::new_in(path)?;
        temporary.write_all(&[VERSION])?;
        temporary.write_all(&nonce)?;
        temporary.write_all(&data)?;
        temporary.as_file().sync_all()?;
        temporary
            .persist(path.join(SEALED))
            .map_err(|err| err.error)?;
        #[cfg(unix)]
        File::open(path)?.sync_all()?;
        Ok(())
    }

    pub(crate) fn allows(&self, provider: &str, id: &str, hash: &str) -> bool {
        self.entries
            .get(provider)
            .is_some_and(|entry| entry.allows(id, hash))
    }

    pub(crate) fn dispatch(mut self, provider: String, id: &str, hash: &str) -> Option<Dispatch> {
        let entry = self.entries.remove(&provider)?;
        entry.allows(id, hash).then_some(Dispatch {
            provider,
            key: entry.key,
        })
    }

    pub(crate) fn status(&self, db: &Connection) -> Result<BTreeMap<&'static str, Status>> {
        let paired = select(db, "SELECT id,hash FROM devices", &[], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        Ok(PROVIDERS
            .into_iter()
            .map(|provider| (provider, self.metadata(provider, &paired)))
            .collect())
    }

    fn metadata(&self, provider: &str, paired: &[(String, String)]) -> Status {
        match self.entries.get(provider) {
            Some(entry) => {
                let devices = entry
                    .devices
                    .keys()
                    .filter(|id| {
                        *id == "center"
                            || paired
                                .iter()
                                .any(|(paired, hash)| paired == *id && entry.allows(id, hash))
                    })
                    .cloned()
                    .collect();
                Status {
                    configured: true,
                    devices,
                }
            }
            None => Status {
                configured: false,
                devices: vec!["center".into()],
            },
        }
    }
}

impl Entry {
    fn allows(&self, id: &str, hash: &str) -> bool {
        match self.devices.get(id) {
            // The reserved center identity also requires local transport in the node middleware.
            Some(None) => id == "center",
            Some(Some(bound)) => auth::equal(bound.as_bytes(), hash.as_bytes()),
            None => false,
        }
    }
}

pub(crate) fn edit(
    store: &Store,
    db: &mut Connection,
    provider: &str,
    patch: Option<Edit>,
) -> Result<Status> {
    if !PROVIDERS.contains(&provider) {
        return Err(Problem::missing("未找到此模型连接。"));
    }
    let tx = write_transaction(db)?;
    let path = store.provider_vault();
    let mut vault = Vault::read(path)?;
    if let Some(Edit { key, devices }) = patch {
        if key.is_none() && devices.is_none() {
            return Err(Problem::bad("请填写新的模型凭据或选择授权设备。"));
        }
        let bindings = devices.map(|list| grants(&tx, list)).transpose()?;
        if let Some(key) = key {
            if key.is_empty()
                || key.len() > 4096
                || !key.bytes().all(|byte| byte.is_ascii_graphic())
            {
                return Err(Problem::bad("模型凭据格式无效。"));
            }
            let devices = bindings.unwrap_or_else(|| {
                vault
                    .entries
                    .remove(provider)
                    .map(|entry| entry.devices)
                    .unwrap_or_else(|| BTreeMap::from([("center".into(), None)]))
            });
            vault
                .entries
                .insert(provider.to_owned(), Entry { key, devices });
        } else {
            let entry = vault
                .entries
                .get_mut(provider)
                .ok_or_else(|| Problem::conflict("请先保存此模型连接的凭据。"))?;
            entry.devices = bindings.ok_or_else(|| Problem::bad("请选择授权设备。"))?;
        }
        vault.write(path)?;
    } else if vault.entries.remove(provider).is_some() {
        vault.write(path)?;
    }
    let result = vault
        .status(&tx)?
        .remove(provider)
        .ok_or_else(invalid_vault)?;
    tx.commit()?;
    Ok(result)
}

fn grants(db: &Connection, devices: Vec<String>) -> Result<BTreeMap<String, Option<String>>> {
    if devices.len() > 64 {
        return Err(Problem::bad("授权设备数量超出限制。"));
    }
    let mut grants = BTreeMap::new();
    for id in devices {
        auth::device_id(&id)?;
        let fingerprint = if id == "center" {
            None
        } else {
            Some(
                db.query_row("SELECT hash FROM devices WHERE id=?1", [&id], |row| {
                    row.get(0)
                })
                .optional()?
                .ok_or_else(|| Problem::missing("授权列表中存在未登记设备。"))?,
            )
        };
        grants.insert(id, fingerprint);
    }
    Ok(grants)
}

fn invalid_vault() -> Problem {
    Problem::internal(io::Error::other("invalid provider vault"))
}

fn check_directory(path: &Path) -> Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_dir() {
        return Err(invalid_vault());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(invalid_vault());
        }
    }
    Ok(true)
}

fn read_private(path: &Path) -> Result<Option<Zeroizing<Vec<u8>>>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_file() || metadata.len() > MAX_FILE {
        return Err(invalid_vault());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(invalid_vault());
        }
    }
    let mut bytes = Zeroizing::new(Vec::new());
    File::open(path)?
        .take(MAX_FILE + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(invalid_vault());
    }
    Ok(Some(bytes))
}

fn cipher(key: &[u8]) -> Result<LessSafeKey> {
    Ok(LessSafeKey::new(
        UnboundKey::new(&AES_256_GCM, key).map_err(|_| invalid_vault())?,
    ))
}

fn master_key(folder: &Path, create: bool) -> Result<Zeroizing<Vec<u8>>> {
    let path = folder.join(MASTER);
    if let Some(bytes) = read_private(&path)? {
        return protect_master(bytes, false);
    }
    if !create {
        return Err(invalid_vault());
    }
    let mut key = Zeroizing::new(vec![0; 32]);
    getrandom::fill(&mut key).map_err(Problem::internal)?;
    let wrapped = protect_master(key.clone(), true)?;
    auth::write_new(&path, &wrapped)?;
    #[cfg(unix)]
    File::open(folder)?.sync_all()?;
    Ok(key)
}

#[cfg(not(windows))]
fn protect_master(bytes: Zeroizing<Vec<u8>>, _encrypt: bool) -> Result<Zeroizing<Vec<u8>>> {
    Ok(bytes)
}

#[cfg(windows)]
fn protect_master(mut bytes: Zeroizing<Vec<u8>>, encrypt: bool) -> Result<Zeroizing<Vec<u8>>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };
    use zeroize::Zeroize;

    let size = u32::try_from(bytes.len()).map_err(Problem::internal)?;
    let input = CRYPT_INTEGER_BLOB {
        cbData: size,
        pbData: bytes.as_mut_ptr(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // DPAPI initializes its output allocation on success while input stays borrowed.
    let ok = unsafe {
        if encrypt {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if ok == 0 || output.pbData.is_null() {
        return Err(invalid_vault());
    }
    // DPAPI transfers this allocation to the caller.
    let protected = unsafe {
        let allocation = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let protected = Zeroizing::new(allocation.to_vec());
        allocation.zeroize();
        LocalFree(output.pbData.cast());
        protected
    };
    Ok(protected)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use uuid::Uuid;

    use super::*;
    use crate::{auth::Device, jobs};

    const FIRST: &str = "fixture-model-credential-one";
    const SECOND: &str = "fixture-model-credential-two";

    fn device(store: &Store, id: &str) -> Device {
        let token = auth::token::<32>().unwrap();
        store.pair(id, &token).unwrap();
        Device {
            id: id.into(),
            hash: auth::digest(token.as_bytes()),
        }
    }

    fn patch(store: &Store, db: &mut Connection, options: Value) -> Status {
        edit(
            store,
            db,
            "deepseek",
            Some(serde_json::from_value(options).unwrap()),
        )
        .unwrap()
    }

    #[test]
    fn vault_is_sealed_on_disk_and_rotation_preserves_grants() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let mut db = store.connect().unwrap();
        let node = device(&store, "node");
        let status = patch(&store, &mut db, json!({"key":FIRST,"devices":[node.id]}));
        assert_eq!(
            serde_json::to_value(status).unwrap(),
            json!({"configured":true,"devices":[node.id]})
        );
        let path = store.provider_vault().join(SEALED);
        let first_seal = fs::read(&path).unwrap();
        assert!(
            !first_seal
                .windows(FIRST.len())
                .any(|window| window == FIRST.as_bytes())
        );
        drop(db);
        let store = Store::open(folder.path()).unwrap();
        let mut db = store.connect().unwrap();
        let status = patch(&store, &mut db, json!({"key":SECOND}));
        assert_eq!(status.devices, [node.id.as_str()]);
        assert_ne!(first_seal, fs::read(&path).unwrap());
        let vault = Vault::read(store.provider_vault()).unwrap();
        let token = vault
            .dispatch("deepseek".into(), &node.id, &node.hash)
            .unwrap();
        assert!(token.key.as_str() == SECOND);
        let removed = edit(&store, &mut db, "deepseek", None).unwrap();
        assert!(!removed.configured);
        assert!(
            Vault::read(store.provider_vault())
                .unwrap()
                .dispatch("deepseek".into(), &node.id, &node.hash)
                .is_none()
        );
    }

    #[test]
    fn grant_is_restricted_to_fresh_leased_provider_and_paired_identity() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let mut db = store.connect().unwrap();
        let local = device(&store, "center");
        let other = device(&store, "remote");
        let caps = json!({"caps":[],"managed_connections":true});
        jobs::claim(&store, &mut db, &local, &caps).unwrap();
        jobs::claim(&store, &mut db, &other, &caps).unwrap();
        let status = patch(&store, &mut db, json!({"key":FIRST}));
        assert_eq!(status.devices, ["center"]);
        let id = Uuid::new_v4().to_string();
        jobs::submit(
            &store,
            &mut db,
            json!({"id":id,"kind":"chat","provider":"deepseek","prompt":"测试授权"}),
        )
        .unwrap();
        assert!(
            jobs::claim(&store, &mut db, &other, &caps)
                .unwrap()
                .is_null()
        );
        let job = jobs::claim(&store, &mut db, &local, &caps).unwrap();
        assert_eq!(job["credential_source"], "managed");
        assert!(job["key"].is_null());
        let packet = json!({"id":id,"lease":job["lease"],"provider":"minimax"});
        assert_eq!(
            jobs::connection(&store, &mut db, &other, &packet)
                .err()
                .unwrap()
                .status
                .as_u16(),
            403
        );
        let token = jobs::connection(&store, &mut db, &local, &packet).unwrap();
        assert_eq!(token.provider, "deepseek");
        assert!(token.key.as_str() == FIRST);
        db.execute("UPDATE jobs SET touched=0 WHERE id=?1", [&id])
            .unwrap();
        jobs::pulse(&mut db, &local, &packet).unwrap();
        assert_eq!(
            jobs::connection(&store, &mut db, &local, &packet)
                .err()
                .unwrap()
                .status
                .as_u16(),
            403
        );

        patch(&store, &mut db, json!({"devices":[other.id]}));
        store.revoke(&other.id).unwrap();
        let replaced = device(&store, "remote");
        assert_eq!(
            jobs::claim(&store, &mut db, &other, &caps)
                .unwrap_err()
                .status
                .as_u16(),
            401
        );
        let vault = Vault::read(store.provider_vault()).unwrap();
        assert!(!vault.allows("deepseek", &replaced.id, &replaced.hash));
        assert!(vault.status(&db).unwrap()["deepseek"].devices.is_empty());
    }
}
