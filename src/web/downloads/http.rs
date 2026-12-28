use axum::{
    body::Body,
    http::{header, HeaderMap, StatusCode},
    response::Response,
};
use std::fmt::Write;

fn disposition(name: &str) -> String {
    let mut value = String::from("attachment; filename=\"download\"; filename*=UTF-8''");
    for c in name.chars() {
        if c.is_control()
            || matches!(c,'\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            value.push('_');
        } else if c.is_ascii_alphanumeric() || "-._~".contains(c) {
            value.push(c);
        } else {
            for b in c.encode_utf8(&mut [0; 4]).bytes() {
                write!(&mut value, "%{b:02X}").unwrap();
            }
        }
    }
    value
}

fn number(value: &str) -> Option<u64> {
    if !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn range(value: &str, size: u64) -> Option<(u64, u64)> {
    let (unit, spec) = value.split_once('=')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (start, end) = spec.trim().split_once('-')?;
    if start.is_empty() {
        let count = number(end)?.min(size);
        return (count > 0).then_some((size - count, count));
    }
    let start = number(start)?;
    let end = if end.is_empty() {
        size
    } else {
        number(end)?.saturating_add(1).min(size)
    };
    (start < end).then(|| (start, end - start))
}

pub(super) struct Version {
    pub size: u64,
    pub etag: String,
}

pub(super) struct Selection {
    pub version: Version,
    pub status: StatusCode,
    pub start: u64,
    pub len: u64,
}

impl Selection {
    pub fn new(version: Version, headers: &HeaderMap) -> Self {
        let size = version.size;
        let mut validators = headers.get_all(header::IF_RANGE).iter();
        let (status, start, len) = if headers.contains_key(header::RANGE)
            && validators
                .next()
                .is_none_or(|v| v.as_bytes() == version.etag.as_bytes())
            && validators.next().is_none()
        {
            let mut values = headers.get_all(header::RANGE).iter();
            let part = values
                .next()
                .and_then(|s| s.to_str().ok())
                .and_then(|s| range(s, size));
            match part {
                Some((start, len)) if values.next().is_none() => {
                    (StatusCode::PARTIAL_CONTENT, start, len)
                }
                _ => (StatusCode::RANGE_NOT_SATISFIABLE, 0, 0),
            }
        } else {
            (StatusCode::OK, 0, size)
        };
        Self {
            version,
            status,
            start,
            len,
        }
    }

    fn content_range(&self) -> Option<String> {
        match self.status {
            StatusCode::PARTIAL_CONTENT => Some(format!(
                "bytes {}-{}/{}",
                self.start,
                self.start + self.len - 1,
                self.version.size
            )),
            StatusCode::RANGE_NOT_SATISFIABLE => Some(format!("bytes */{}", self.version.size)),
            _ => None,
        }
    }

    // B supplies only the version and size. Recompute the selected range and
    // check that its status and framing agree before committing A's headers.
    pub fn upstream(
        status: StatusCode,
        headers: &HeaderMap,
        requested: &HeaderMap,
    ) -> Option<Self> {
        if headers.contains_key(header::CONTENT_ENCODING)
            || headers.contains_key(header::TRANSFER_ENCODING)
            || [header::ETAG, header::CONTENT_LENGTH, header::CONTENT_RANGE]
                .iter()
                .any(|key| headers.get_all(key).iter().nth(1).is_some())
        {
            return None;
        }
        let etag = headers.get(header::ETAG)?.to_str().ok()?;
        let tag = etag.strip_prefix('"')?.strip_suffix('"')?;
        if tag.len() != 64 || !tag.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let len = number(headers.get(header::CONTENT_LENGTH)?.to_str().ok()?)?;
        let part = match headers.get(header::CONTENT_RANGE) {
            Some(v) => Some(v.to_str().ok()?),
            None => None,
        };
        let size = if status == StatusCode::OK {
            len
        } else {
            number(part?.rsplit_once('/')?.1)?
        };
        if size == 0 || size > i64::MAX as u64 {
            return None;
        }
        let selected = Self::new(
            Version {
                size,
                etag: etag.to_owned(),
            },
            requested,
        );
        if selected.status != status
            || selected.len != len
            || selected.content_range().as_deref() != part
        {
            return None;
        }
        Some(selected)
    }

    pub fn response(&self, name: &str, body: Body) -> Response {
        let mut builder = Response::builder()
            .status(self.status)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::CONTENT_DISPOSITION, disposition(name))
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .header(header::CACHE_CONTROL, "no-store")
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::ETAG, &self.version.etag)
            .header(header::CONTENT_LENGTH, self.len)
            .header(header::CONNECTION, "close");
        if let Some(part) = self.content_range() {
            builder = builder.header(header::CONTENT_RANGE, part);
        }
        builder.body(body).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn select(request: &HeaderMap) -> Selection {
        Selection::new(
            Version {
                size: 100,
                etag: format!("\"{}\"", "a".repeat(64)),
            },
            request,
        )
    }

    #[test]
    fn single_byte_ranges_and_invalid_requests() {
        for (value, start, len) in [
            ("bytes=0-0", 0, 1),
            ("bytes=90-", 90, 10),
            ("bytes=-8", 92, 8),
            ("bytes=-101", 0, 100),
            ("bytes=90-120", 90, 10),
        ] {
            assert_eq!(range(value, 100), Some((start, len)), "{value}");
        }
        for value in [
            "bytes=-0",
            "bytes=-",
            "bytes=10-1",
            "bytes=100-",
            "bytes=0-1,3-4",
            "bytes=+1-",
            "bytes=18446744073709551616-",
            "other=0-",
        ] {
            assert_eq!(range(value, 100), None, "{value}");
        }
        let mut req = HeaderMap::new();
        req.append(header::RANGE, "bytes=0-1".parse().unwrap());
        req.append(header::RANGE, "bytes=3-4".parse().unwrap());
        let selected = select(&req);
        assert_eq!(selected.status, 416);
        assert_eq!(selected.content_range().unwrap(), "bytes */100");
        assert_eq!(selected.len, 0);
    }

    #[test]
    fn only_matching_strong_if_range_resumes() {
        let mut req = HeaderMap::new();
        let etag = select(&req).version.etag;
        req.insert(header::RANGE, "bytes=42-".parse().unwrap());
        req.insert(header::IF_RANGE, etag.parse().unwrap());
        let selected = select(&req);
        assert_eq!(selected.status, 206);
        assert_eq!(selected.content_range().unwrap(), "bytes 42-99/100");
        req.append(header::IF_RANGE, etag.parse().unwrap());
        assert_eq!(select(&req).status, 200);
        for old in [
            "\"other\"",
            &format!("W/{etag}"),
            "Sun, 06 Nov 1994 08:49:37 GMT",
        ] {
            req.insert(header::IF_RANGE, old.parse().unwrap());
            let selected = select(&req);
            assert_eq!(selected.status, 200);
            assert_eq!(selected.len, 100);
            assert_eq!(selected.content_range(), None);
        }
    }

    #[test]
    fn attachment_is_safe_even_for_hostile_names_and_upstream_headers() {
        let req = HeaderMap::new();
        let mut headers = select(&req)
            .response("other", Body::empty())
            .into_parts()
            .0
            .headers;
        headers.insert(header::CONTENT_TYPE, "text/html".parse().unwrap());
        headers.insert(header::CONTENT_DISPOSITION, "inline".parse().unwrap());
        headers.insert(header::SET_COOKIE, "attack=1".parse().unwrap());
        let selected = Selection::upstream(StatusCode::OK, &headers, &req).unwrap();
        let response = selected.response("中 #\"'%\r\n\u{202e}😀.html", Body::empty());
        let result = response.headers();
        assert_eq!(result[header::CONTENT_DISPOSITION],
            "attachment; filename=\"download\"; filename*=UTF-8''%E4%B8%AD%20%23%22%27%25___%F0%9F%98%80.html");
        assert_eq!(result[header::CONTENT_TYPE], "application/octet-stream");
        assert_eq!(result[header::ACCEPT_RANGES], "bytes");
        assert_eq!(result[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(result[header::CACHE_CONTROL], "no-store");
        assert!(!result.contains_key(header::SET_COOKIE));
        headers.insert(header::CONTENT_ENCODING, "gzip".parse().unwrap());
        assert!(Selection::upstream(StatusCode::OK, &headers, &req).is_none());
        headers.remove(header::CONTENT_ENCODING);
        headers.append(header::ETAG, headers[header::ETAG].clone());
        assert!(Selection::upstream(StatusCode::OK, &headers, &req).is_none());
        headers.insert(header::ETAG, "bogus".parse().unwrap());
        assert!(Selection::upstream(StatusCode::OK, &headers, &req).is_none());
    }

    #[test]
    fn relay_requires_an_exact_match_including_unsatisfiable_ranges() {
        for value in ["bytes=5-9", "bytes=120-"] {
            let mut req = HeaderMap::new();
            req.insert(header::RANGE, value.parse().unwrap());
            let response = select(&req).response("a", Body::empty());
            let mut headers = response.headers().clone();
            assert!(Selection::upstream(response.status(), &headers, &req).is_some());
            headers.insert(header::CONTENT_RANGE, "bytes 0-2/100".parse().unwrap());
            assert!(Selection::upstream(response.status(), &headers, &req).is_none());
        }
    }
}
