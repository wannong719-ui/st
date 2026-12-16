use windows::{
    Win32::{Foundation::E_FAIL, Security::Cryptography::*},
    core::{Error, Result},
};

pub const SIGNATURE_BYTES: usize = 384;

fn hash(data: &[u8]) -> Result<[u8; 32]> {
    let mut out = [0; 32];
    unsafe {
        BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out).ok()?;
    }
    Ok(out)
}
pub fn digest(data: &[u8]) -> Result<String> {
    Ok(hash(data)?.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn verify(public_key: &[u8], data: &[u8], signature: &[u8]) -> Result<()> {
    if signature.len() != SIGNATURE_BYTES {
        return Err(Error::new(E_FAIL, "签名长度无效"));
    }
    let hash = hash(data)?;
    let padding = BCRYPT_PKCS1_PADDING_INFO {
        pszAlgId: BCRYPT_SHA256_ALGORITHM,
    };
    let mut key = BCRYPT_KEY_HANDLE::default();
    unsafe {
        BCryptImportKeyPair(
            BCRYPT_RSA_ALG_HANDLE,
            None,
            BCRYPT_RSAPUBLIC_BLOB,
            &mut key,
            public_key,
            0,
        )
        .ok()?;
        let status = BCryptVerifySignature(
            key,
            Some((&raw const padding).cast()),
            &hash,
            signature,
            BCRYPT_PAD_PKCS1,
        );
        let _ = BCryptDestroyKey(key);
        status
            .ok()
            .map_err(|_| Error::new(E_FAIL, "签名无效，请使用 ST 官方签名的文件"))
    }
}
