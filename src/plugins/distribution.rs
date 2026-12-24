use super::*;
use network::Response;
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{
            ERROR_FILE_NOT_FOUND, ERROR_FILE_TOO_LARGE, HTTP_E_STATUS_FORBIDDEN,
            HTTP_E_STATUS_NOT_FOUND, HTTP_E_STATUS_REQUEST_TIMEOUT, TRUST_E_BAD_DIGEST,
        },
        Networking::WinHttp::{
            ERROR_WINHTTP_CANNOT_CONNECT, ERROR_WINHTTP_CONNECTION_ERROR,
            ERROR_WINHTTP_NAME_NOT_RESOLVED, ERROR_WINHTTP_SECURE_FAILURE, ERROR_WINHTTP_TIMEOUT,
        },
    },
    core::HRESULT,
};

const PAGES: &str = "wannong719-ui.github.io";
const RAW: &str = "raw.githubusercontent.com";
const API: &str = "api.github.com";
const SOURCES: [&str; 3] = [PAGES, RAW, API];
const CATALOG_TIMEOUT: Duration = Duration::from_secs(12);
const RETRY_DELAY: Duration = Duration::from_millis(500);

// FACILITY_HTTP preserves the status in errors.log without logging URLs.
const fn http(status: u32) -> HRESULT {
    HRESULT((0x8019_0000 | status) as i32)
}

fn body(response: Response) -> Result<Vec<u8>> {
    match response {
        Response::Body(bytes) => Ok(bytes),
        Response::Status(status) => Err(Error::new(
            http(status),
            match status {
                403 => "GitHub 拒绝了请求，请稍后重试".into(),
                404 => "GitHub 上暂时找不到该文件，请稍后重试".into(),
                429 => "GitHub 请求过于频繁，请稍后重试".into(),
                _ => format!("GitHub 返回 HTTP {status}"),
            },
        )),
    }
}

fn transient(code: HRESULT) -> bool {
    code == HTTP_E_STATUS_REQUEST_TIMEOUT
        || (http(500).0..=http(599).0).contains(&code.0)
        || [
            ERROR_WINHTTP_TIMEOUT,
            ERROR_WINHTTP_NAME_NOT_RESOLVED,
            ERROR_WINHTTP_CANNOT_CONNECT,
            ERROR_WINHTTP_CONNECTION_ERROR,
        ]
        .into_iter()
        .any(|n| code == HRESULT::from_win32(n))
}

pub(super) fn download(host: &str, path: &str, limit: usize) -> Result<Vec<u8>> {
    download_with(
        || network::get(host, path, limit),
        Duration::from_millis(600),
    )
}

pub(super) fn download_with(
    mut get: impl FnMut() -> Result<Response>,
    delay: Duration,
) -> Result<Vec<u8>> {
    let result = match get().and_then(body) {
        Err(e) if transient(e.code()) => {
            std::thread::sleep(delay);
            get().and_then(body)
        }
        result => result,
    };
    result.map_err(|e| {
        if transient(e.code()) {
            Error::new(e.code(), "插件下载失败，请检查网络或代理后重试")
        } else {
            e
        }
    })
}

fn metadata(host: &str, path: &str, limit: usize) -> Result<Vec<u8>> {
    let response = if host == API {
        network::github_content(path, limit)
    } else {
        network::metadata(host, path, limit)
    };
    body(response.map_err(|err| {
        // The metadata size cap rejects oversized proxy/error pages before decoding.
        if err.code() == ERROR_FILE_TOO_LARGE.to_hresult() {
            Error::from_hresult(TRUST_E_BAD_DIGEST)
        } else {
            err
        }
    })?)
}

pub fn refresh_catalog() -> Result<Catalog> {
    User::current()?.files(|| refresh_in(&Manager::directory()?))
}

pub(super) fn refresh_in(dir: &Path) -> Result<Catalog> {
    fs::create_dir_all(dir)?;
    refresh_with(dir, CATALOG_TIMEOUT, |deadline| {
        // A new thread does not inherit the caller's impersonation token.
        User::current()?.files(|| fetch_until(deadline, metadata))
    })
}

fn timeout() -> Error {
    Error::from_hresult(HRESULT::from_win32(ERROR_WINHTTP_TIMEOUT))
}

// WinHTTP timeouts apply per operation. Bound the caller's wait even when a
// synchronous request is stuck in proxy discovery, DNS or a read. Only the
// waiting thread may commit a verified catalog, never a late worker.
fn refresh_with(
    dir: &Path,
    budget: Duration,
    load: impl FnOnce(Instant) -> Result<(Vec<u8>, Catalog)> + Send + 'static,
) -> Result<Catalog> {
    let deadline = Instant::now() + budget;
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("st-catalog".into())
        .spawn(move || {
            let _ = tx.send(load(deadline));
        })?;
    let result = rx
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|err| match err {
            mpsc::RecvTimeoutError::Timeout => timeout(),
            mpsc::RecvTimeoutError::Disconnected => error("插件目录任务意外退出"),
        })??;
    if Instant::now() >= deadline {
        return Err(timeout());
    }
    cache_catalog(dir, result)
}

fn cache_catalog(dir: &Path, (bytes, catalog): (Vec<u8>, Catalog)) -> Result<Catalog> {
    output::write_image(&dir.join("catalog-v3.dat"), &bytes)?;
    Ok(catalog)
}

pub fn catalog_error(err: &Error) -> &'static str {
    let code = err.code();
    match code {
        TRUST_E_BAD_DIGEST => "插件目录校验失败，已保留原列表，请稍后重试",
        HTTP_E_STATUS_FORBIDDEN => "GitHub 拒绝访问插件目录，请稍后重试",
        HTTP_E_STATUS_NOT_FOUND => "未找到插件目录，请稍后重试",
        _ if code == http(429) => "GitHub 请求过于频繁，请稍后重试",
        _ if code == HRESULT::from_win32(ERROR_WINHTTP_TIMEOUT)
            || code == HTTP_E_STATUS_REQUEST_TIMEOUT =>
        {
            "获取插件目录超时，请检查网络或代理后重试"
        }
        _ if code == HRESULT::from_win32(ERROR_WINHTTP_SECURE_FAILURE) => {
            "无法建立安全连接，请检查系统时间和网络"
        }
        _ if (http(400).0..=http(599).0).contains(&code.0) => "插件目录服务暂时不可用，请稍后重试",
        _ if (HRESULT::from_win32(12000).0..=HRESULT::from_win32(12199).0).contains(&code.0) => {
            "无法连接插件目录，请检查网络或代理后重试"
        }
        _ => "无法刷新插件目录，请检查本地存储空间和权限",
    }
}

fn path(host: &str, channel: &str, name: &str) -> String {
    match host {
        PAGES => format!("/st-plugins/{channel}/{name}"),
        RAW => format!("/wannong719-ui/st-plugins/refs/heads/catalog/{channel}/{name}"),
        API => format!("/repos/wannong719-ui/st-plugins/contents/{channel}/{name}?ref=catalog"),
        _ => unreachable!(),
    }
}

// A missing signature is the only signal that this origin lacks the channel.
// Always fetch the pair together, even if a prior source returned a valid-sized signature.
fn read_pair(
    host: &str,
    channel: &str,
    get: &impl Fn(&str, &str, usize) -> Result<Vec<u8>>,
) -> Result<Option<(Vec<u8>, Catalog)>> {
    let mut bytes = match get(
        host,
        &path(host, channel, "index.sig"),
        package::SIGNATURE_BYTES,
    ) {
        Err(e)
            if e.code() == HTTP_E_STATUS_NOT_FOUND
                || e.code() == ERROR_FILE_NOT_FOUND.to_hresult() =>
        {
            return Ok(None);
        }
        other => other?,
    };
    if bytes.len() != package::SIGNATURE_BYTES {
        return Err(Error::from_hresult(TRUST_E_BAD_DIGEST));
    }
    bytes.extend(get(
        host,
        &path(host, channel, "index.json"),
        package::MAX_INDEX,
    )?);
    let entries = catalog(&bytes).map_err(|_| Error::from_hresult(TRUST_E_BAD_DIGEST))?;
    Ok(Some((bytes, Catalog(entries))))
}

#[cfg(test)]
pub(super) fn fetch_catalog(
    dir: &Path,
    get: impl Fn(&str, &str, usize) -> Result<Vec<u8>>,
) -> Result<Catalog> {
    cache_catalog(dir, fetch_until(Instant::now() + CATALOG_TIMEOUT, get)?)
}

fn fetch_until(
    deadline: Instant,
    get: impl Fn(&str, &str, usize) -> Result<Vec<u8>>,
) -> Result<(Vec<u8>, Catalog)> {
    let request = |host: &str, path: &str, limit| {
        if Instant::now() >= deadline {
            return Err(timeout());
        }
        get(host, path, limit)
    };
    for channel in ["v3.3", "v3.2", "v3.1"] {
        let mut failure = None;
        let mut retry = None;
        let mut sources = SOURCES.into_iter();
        let mut retried = false;
        // Try alternate hosts first. Allow one extra request pair across all hosts,
        // skipping it if the initial attempts have already been slow.
        while let Some(host) = sources.next().or_else(|| {
            let host = retry
                .take()
                .filter(|_| Instant::now() + RETRY_DELAY < deadline)?;
            retried = true;
            std::thread::sleep(RETRY_DELAY);
            Some(host)
        }) {
            let pair = read_pair(host, channel, &request);
            if Instant::now() >= deadline {
                return Err(timeout());
            }
            match pair {
                Ok(None) => continue,
                Ok(Some(pair)) => return Ok(pair),
                Err(err) => {
                    if transient(err.code()) && !retried {
                        retry.get_or_insert(host);
                    }
                    if failure.is_none() || err.code() == TRUST_E_BAD_DIGEST {
                        failure = Some(err);
                    }
                }
            }
        }
        // Never downgrade because of a network, permission or integrity failure.
        if let Some(err) = failure {
            return Err(err);
        }
    }
    Err(Error::from_hresult(HTTP_E_STATUS_NOT_FOUND))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[test]
    fn timeout_preserves_cache_and_discards_late_catalog() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let cache = tmp.path().join("catalog-v3.dat");
        fs::write(&cache, b"previous")?;
        let (release, wait) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        let result = refresh_with(tmp.path(), Duration::from_millis(30), move |_| {
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            done.send(()).unwrap();
            Ok((b"late".to_vec(), Catalog(BTreeMap::new())))
        });
        assert!(catalog_error(&result.err().unwrap()).contains("超时"));
        assert_eq!(fs::read(&cache)?, b"previous");
        refresh_with(tmp.path(), CATALOG_TIMEOUT, |_| {
            Ok((b"new".to_vec(), Catalog(BTreeMap::new())))
        })?;
        release.send(()).unwrap();
        finished.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(fs::read(cache)?, b"new");
        Ok(())
    }

    #[test]
    fn expired_signature_request_stops_before_index_or_fallback() {
        let deadline = Instant::now() + Duration::from_millis(30);
        let calls = Cell::new(0);
        let result = fetch_until(deadline, |_, path, limit| {
            calls.set(calls.get() + 1);
            assert!(path.ends_with("index.sig"));
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            Ok(vec![0; limit])
        });
        assert_eq!(result.err().unwrap().code(), timeout().code());
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn retry_delay_must_fit_in_remaining_budget() {
        let calls = Cell::new(0);
        let result = fetch_until(Instant::now() + RETRY_DELAY, |_, _, _| {
            calls.set(calls.get() + 1);
            body(Response::Status(503))
        });
        assert_eq!(result.err().unwrap().code(), http(503));
        assert_eq!(calls.get(), SOURCES.len());
    }

    #[test]
    fn package_retries_only_a_transient_failure() -> Result<()> {
        for status in [403, 404, 429, 408, 503] {
            let mut calls = 0;
            let result = download_with(
                || {
                    calls += 1;
                    Ok(if calls == 1 {
                        Response::Status(status)
                    } else {
                        Response::Body(vec![42])
                    })
                },
                Duration::ZERO,
            );
            if matches!(status, 408 | 503) {
                assert_eq!(result?, [42]);
                assert_eq!(calls, 2);
            } else {
                assert_eq!(result.unwrap_err().code(), http(status));
                assert_eq!(calls, 1);
            }
        }
        Ok(())
    }

    #[test]
    fn catalog_retry_is_bounded_and_skips_rate_limits() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        for (status, count, reason) in [(429, 3, "频繁"), (503, 4, "服务"), (408, 4, "超时")]
        {
            let calls = RefCell::new(Vec::new());
            let result = fetch_catalog(tmp.path(), |host, _, _| {
                calls.borrow_mut().push(host.to_owned());
                body(Response::Status(status))
            });
            assert!(catalog_error(&result.err().unwrap()).contains(reason));
            let calls = calls.into_inner();
            assert_eq!(calls.len(), count);
            assert_eq!(&calls[..3], SOURCES);
            assert_eq!(calls.last().unwrap(), if count == 4 { PAGES } else { API });
        }
        assert!(!tmp.path().join("catalog-v3.dat").exists());
        Ok(())
    }

    #[test]
    #[ignore = "requires network access to all public plugin catalog sources"]
    fn published_catalog_sources() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        for source in SOURCES {
            let result = fetch_catalog(tmp.path(), |host, path, limit| {
                if host == source {
                    return metadata(host, path, limit);
                }
                // Deliberately fail Pages after the signature, and corrupt Raw.
                if host == PAGES && path.ends_with("index.json") {
                    return Err(Error::from_hresult(HRESULT::from_win32(
                        ERROR_WINHTTP_CONNECTION_ERROR,
                    )));
                }
                Ok(vec![0; package::SIGNATURE_BYTES])
            })?;
            assert!(result.0.contains_key("st.scroll") && result.0.contains_key("st.recording"));
            let cached = Manager::at(tmp.path())?;
            assert!(cached.catalog.keys().eq(result.0.keys()));
            println!("{source} verified {} plugins", result.0.len());
        }
        Ok(())
    }
}
