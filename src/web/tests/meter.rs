//! The prepaid meter API: entries, vouchers, photos and settings.

use super::*;

/// A fake voucher token (never a real one): 20 digits ending 6789.
const TOKEN: &str = "0000-1111 2222-3333 6789";
const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0];

fn reading(balance: f64) -> Value {
    json!({"ts_ms": now_ms() - 60_000, "kind": "reading", "balance_kwh": balance})
}

fn topup(loaded: f64, voucher_id: Option<i64>) -> Value {
    json!({"ts_ms": now_ms() - 60_000, "kind": "topup", "loaded_kwh": loaded, "voucher_id": voucher_id})
}

fn voucher(token: Option<&str>) -> Value {
    json!({"purchased_ms": now_ms() - 120_000, "amount_rand": 100.0, "kwh": 40.0, "token": token})
}

fn id_of(r: &Res) -> i64 {
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    serde_json::from_str::<Value>(&r.body).unwrap()["id"].as_i64().unwrap()
}

async fn view(f: &Fx, cookie: Option<&str>) -> Value {
    let r = send(&f.app, "GET", "/api/meter", None, cookie, false).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    serde_json::from_str(&r.body).unwrap()
}

fn is(r: &Res, status: u16, error: &str) {
    assert_eq!((r.status.as_u16(), error_of(r).as_str()), (status, error), "{}", r.body);
}

/// A request with these bytes and headers; returns the status, content type,
/// cache control and body bytes.
async fn raw(
    f: &Fx,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    ctype: Option<&str>,
    body: Vec<u8>,
) -> (StatusCode, Option<String>, Option<String>, Vec<u8>) {
    let mut b = Request::builder().method(method).uri(uri).header("x-shedwatch", "1");
    if let Some(c) = cookie {
        b = b.header("cookie", c);
    }
    if let Some(t) = ctype {
        b = b.header("content-type", t);
    }
    let res = f.app.clone().oneshot(b.body(Body::from(body)).unwrap()).await.unwrap();
    let h = |n| res.headers().get(n).map(|v: &axum::http::HeaderValue| v.to_str().unwrap().to_string());
    let (ct, cc) = (h(header::CONTENT_TYPE), h(header::CACHE_CONTROL));
    let status = res.status();
    (status, ct, cc, res.into_body().collect().await.unwrap().to_bytes().to_vec())
}

async fn upload(f: &Fx, cookie: Option<&str>, bytes: &[u8]) -> String {
    let (status, _, _, body) = raw(f, "POST", "/api/meter/photos", cookie, Some("image/jpeg"), bytes.to_vec()).await;
    assert_eq!(status, StatusCode::CREATED, "{}", String::from_utf8_lossy(&body));
    serde_json::from_slice::<Value>(&body).unwrap()["name"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn user_can_add_reading_but_not_delete() {
    let f = fx();
    let (admin, user) = locked(&f).await;
    let id = id_of(&send(&f.app, "POST", "/api/meter/entries", Some(reading(120.0)), Some(&user), true).await);
    let r = send(&f.app, "DELETE", &format!("/api/meter/entries/{id}"), None, Some(&user), true).await;
    is(&r, 403, "admins only");
    let v = view(&f, Some(&admin)).await;
    assert_eq!(v["entries"][0]["role"], "user", "{v}");
    let r = send(&f.app, "DELETE", &format!("/api/meter/entries/{id}"), None, Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(view(&f, Some(&admin)).await["entries"], json!([]));
    let r = send(&f.app, "DELETE", &format!("/api/meter/entries/{id}"), None, Some(&admin), true).await;
    is(&r, 404, "no such entry");
}

#[tokio::test]
async fn admin_records_admin_role() {
    let f = fx();
    let (admin, _) = locked(&f).await;
    id_of(&send(&f.app, "POST", "/api/meter/entries", Some(reading(120.0)), Some(&admin), true).await);
    id_of(&send(&f.app, "POST", "/api/meter/vouchers", Some(voucher(None)), Some(&admin), true).await);
    let v = view(&f, Some(&admin)).await;
    assert_eq!((v["entries"][0]["role"].clone(), v["vouchers"][0]["role"].clone()), (json!("admin"), json!("admin")));
}

#[tokio::test]
async fn open_install_records_open_role() {
    let f = fx();
    // An Admin password alone does not lock viewing; with no session the role is "open".
    setup(&f).await;
    id_of(&send(&f.app, "POST", "/api/meter/entries", Some(reading(120.0)), None, true).await);
    id_of(&send(&f.app, "POST", "/api/meter/vouchers", Some(voucher(None)), None, true).await);
    let v = view(&f, None).await;
    assert_eq!(v["entries"][0]["role"], "open", "{v}");
    assert_eq!(v["vouchers"][0]["role"], "open", "{v}");
}

#[tokio::test]
async fn writes_need_the_marker_and_json() {
    let f = fx();
    let r = send(&f.app, "POST", "/api/meter/entries", Some(reading(120.0)), None, false).await;
    is(&r, 403, "forbidden");
    let (status, ..) = raw(&f, "POST", "/api/meter/photos", None, Some("application/json"), JPEG.to_vec()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(view(&f, None).await["entries"], json!([]));
}

#[tokio::test]
async fn preview_does_not_store() {
    let f = fx();
    let (admin, _) = locked(&f).await;
    let mut body = reading(120.0);
    body["preview"] = json!(true);
    let r = send(&f.app, "POST", "/api/meter/entries", Some(body), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v: Value = serde_json::from_str(&r.body).unwrap();
    assert!(v.as_object().unwrap().contains_key("check"), "{v}");
    assert_eq!(view(&f, Some(&admin)).await["entries"], json!([]));
    // A preview is validated as a save is.
    let r = send(&f.app, "POST", "/api/meter/entries", Some(json!({"ts_ms": now_ms() - 60_000, "kind": "reading", "preview": true})), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
}

#[tokio::test]
async fn rejects_bad_entries() {
    let f = fx();
    let (admin, _) = locked(&f).await;
    let loaded = id_of(&send(&f.app, "POST", "/api/meter/vouchers", Some(voucher(None)), Some(&admin), true).await);
    id_of(&send(&f.app, "POST", "/api/meter/entries", Some(topup(40.0, Some(loaded))), Some(&admin), true).await);
    let missing_photo = format!("{}.jpg", "ab".repeat(16));
    let mut cases = vec![
        json!({"ts_ms": now_ms() - 60_000, "kind": "reading"}),
        json!({"ts_ms": now_ms() - 60_000, "kind": "topup"}),
        json!({"ts_ms": now_ms() - 60_000, "kind": "reading", "balance_kwh": -1.0}),
        json!({"ts_ms": now_ms() - 60_000, "kind": "topup", "loaded_kwh": -5.0}),
        json!({"ts_ms": now_ms() - 60_000, "kind": "topup", "loaded_kwh": 5.0, "balance_kwh": -1.0}),
        json!({"ts_ms": now_ms() + 11 * 60_000, "kind": "reading", "balance_kwh": 1.0}),
        json!({"ts_ms": now_ms() - 60_000, "kind": "reading", "balance_kwh": 1.0, "photo": "../t.db"}),
        json!({"ts_ms": now_ms() - 60_000, "kind": "reading", "balance_kwh": 1.0, "photo": missing_photo}),
        json!({"ts_ms": now_ms() - 60_000, "kind": "topup", "loaded_kwh": 5.0, "voucher_id": 999}),
        json!({"ts_ms": now_ms() - 60_000, "kind": "topup", "loaded_kwh": 5.0, "voucher_id": loaded}),
        // A reading never loads a voucher.
        json!({"ts_ms": now_ms() - 60_000, "kind": "reading", "balance_kwh": 1.0, "voucher_id": loaded}),
    ];
    cases.push(json!({"ts_ms": now_ms() - 60_000, "kind": "nope", "balance_kwh": 1.0}));
    // The schema refuses it; the API must say 400, not 500.
    cases.push(json!({"ts_ms": now_ms() - 60_000, "kind": "reading", "balance_kwh": 1.0, "loaded_kwh": 5.0}));
    // More than a year ago; a note over 500 characters.
    cases.push(json!({"ts_ms": now_ms() - 366 * 86_400_000, "kind": "reading", "balance_kwh": 1.0}));
    cases.push(json!({"ts_ms": now_ms() - 60_000, "kind": "reading", "balance_kwh": 1.0, "note": "é".repeat(501)}));
    // The same refusals apply to a preview and to an edit.
    let first = view(&f, Some(&admin)).await["entries"][0]["id"].as_i64().unwrap();
    for c in cases.clone() {
        let mut p = c.clone();
        p["preview"] = json!(true);
        let r = send(&f.app, "POST", "/api/meter/entries", Some(p), Some(&admin), true).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "preview {c}: {}", r.body);
        if c["kind"] == "topup" && c["voucher_id"] == json!(loaded) {
            continue; // The entry being edited may keep its own voucher.
        }
        let r = send(&f.app, "PUT", &format!("/api/meter/entries/{first}"), Some(c.clone()), Some(&admin), true).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "edit {c}: {}", r.body);
    }
    for c in cases {
        let r = send(&f.app, "POST", "/api/meter/entries", Some(c.clone()), Some(&admin), true).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{c}: {}", r.body);
        assert!(!error_of(&r).is_empty(), "{c}");
    }
    assert_eq!(view(&f, Some(&admin)).await["entries"].as_array().unwrap().len(), 1);
    // Exactly 500 characters, a time just under a year ago and within 10
    // minutes ahead (a clock slightly fast) are fine.
    let ok = json!({"ts_ms": now_ms() - 364 * 86_400_000, "kind": "reading", "balance_kwh": 1.0, "note": "é".repeat(500)});
    id_of(&send(&f.app, "POST", "/api/meter/entries", Some(ok), Some(&admin), true).await);
    let soon = json!({"ts_ms": now_ms() + 5 * 60_000, "kind": "reading", "balance_kwh": 1.0});
    id_of(&send(&f.app, "POST", "/api/meter/entries", Some(soon), Some(&admin), true).await);
}

#[tokio::test]
async fn refuses_more_than_5000_kwh() {
    let f = fx();
    let (admin, _) = locked(&f).await;
    let first = id_of(&send(&f.app, "POST", "/api/meter/entries", Some(reading(120.0)), Some(&admin), true).await);
    let mut big_topup = topup(5000.5, None);
    big_topup["balance_kwh"] = json!(10.0);
    let mut big_balance = topup(10.0, None);
    big_balance["balance_kwh"] = json!(6000.0);
    for c in [reading(5001.0), big_topup, big_balance] {
        let r = send(&f.app, "POST", "/api/meter/entries", Some(c.clone()), Some(&admin), true).await;
        is(&r, 400, "That's more than 5000 kWh — check the number.");
        let mut p = c.clone();
        p["preview"] = json!(true);
        let r = send(&f.app, "POST", "/api/meter/entries", Some(p), Some(&admin), true).await;
        is(&r, 400, "That's more than 5000 kWh — check the number.");
        let r = send(&f.app, "PUT", &format!("/api/meter/entries/{first}"), Some(c), Some(&admin), true).await;
        is(&r, 400, "That's more than 5000 kWh — check the number.");
    }
    // Exactly 5000 is fine.
    id_of(&send(&f.app, "POST", "/api/meter/entries", Some(reading(5000.0)), Some(&admin), true).await);
    id_of(&send(&f.app, "POST", "/api/meter/entries", Some(topup(5000.0, None)), Some(&admin), true).await);
}

#[tokio::test]
async fn edit_entry_checks_and_relabels() {
    let f = fx();
    let (admin, _) = locked(&f).await;
    let v = id_of(&send(&f.app, "POST", "/api/meter/vouchers", Some(voucher(None)), Some(&admin), true).await);
    let t = id_of(&send(&f.app, "POST", "/api/meter/entries", Some(topup(40.0, Some(v))), Some(&admin), true).await);
    let uri = format!("/api/meter/entries/{t}");
    // A top-up can't become a reading while it still loads a voucher.
    let mut body = json!({"ts_ms": now_ms() - 30_000, "kind": "reading", "balance_kwh": 10.0, "voucher_id": v});
    let r = send(&f.app, "PUT", &uri, Some(body.clone()), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    // Keeping its own voucher is not "already loaded".
    let r = send(&f.app, "PUT", &uri, Some(topup(41.0, Some(v))), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    body["voucher_id"] = Value::Null;
    body["label"] = json!("discrepancy");
    let r = send(&f.app, "PUT", &uri, Some(body), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let e = &view(&f, Some(&admin)).await["entries"][0];
    assert_eq!((e["kind"].clone(), e["label"].clone(), e["voucher_id"].clone()), (json!("reading"), json!("discrepancy"), Value::Null));
    // "match" is the absence of a label, not one to store.
    let mut matched = reading(10.0);
    matched["label"] = json!("match");
    let r = send(&f.app, "PUT", &uri, Some(matched), Some(&admin), true).await;
    is(&r, 400, "label must be discrepancy, unrecorded_topup or null");
    let r = send(&f.app, "PUT", "/api/meter/entries/999", Some(reading(1.0)), Some(&admin), true).await;
    is(&r, 404, "no such entry");
    let r = send(&f.app, "PUT", "/api/meter/entries/x", Some(reading(1.0)), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
}

#[tokio::test]
async fn photo_round_trip() {
    let f = fx();
    let (_, user) = locked(&f).await;
    let name = upload(&f, Some(&user), JPEG).await;
    assert!(crate::meter::photos::valid_name(&name), "{name}");
    let (status, ct, cc, body) = raw(&f, "GET", &format!("/api/meter/photos/{name}"), Some(&user), None, vec![]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ct.as_deref(), Some("image/jpeg"));
    assert_eq!(cc.as_deref(), Some("private, max-age=31536000, immutable"));
    assert_eq!(body, JPEG);
    // Not JPEG, too large, wrong content type.
    let (status, ..) = raw(&f, "POST", "/api/meter/photos", Some(&user), Some("image/jpeg"), b"\x89PNG\r\n\x1a\n".to_vec()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let mut big = JPEG.to_vec();
    big.resize(crate::meter::PHOTO_MAX_BYTES + 1, 0);
    let (status, ..) = raw(&f, "POST", "/api/meter/photos", Some(&user), Some("image/jpeg"), big).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    // Bad and missing names.
    for uri in ["/api/meter/photos/..%2Fx", "/api/meter/photos/..%2Ft.db", &format!("/api/meter/photos/{}.jpg", "ab".repeat(16))] {
        let (status, ..) = raw(&f, "GET", uri, Some(&user), None, vec![]).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
    }
    // Behind the viewing lock.
    let (status, ..) = raw(&f, "GET", &format!("/api/meter/photos/{name}"), None, None, vec![]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // An entry may refer to it.
    let mut body = reading(50.0);
    body["photo"] = json!(name);
    id_of(&send(&f.app, "POST", "/api/meter/entries", Some(body), Some(&user), true).await);
}

#[tokio::test]
async fn delete_entry_removes_photo() {
    let f = fx();
    let (admin, _) = locked(&f).await;
    let dir = f.state.meter_photos.clone();
    let shared = upload(&f, Some(&admin), JPEG).await;
    let own = upload(&f, Some(&admin), JPEG).await;
    // different balances: identical entries are stored once
    let add = |photo: &str, balance: f64| {
        let mut b = reading(balance);
        b["photo"] = json!(photo);
        b
    };
    let a = id_of(&send(&f.app, "POST", "/api/meter/entries", Some(add(&shared, 50.0)), Some(&admin), true).await);
    let b = id_of(&send(&f.app, "POST", "/api/meter/entries", Some(add(&shared, 51.0)), Some(&admin), true).await);
    let c = id_of(&send(&f.app, "POST", "/api/meter/entries", Some(add(&own, 52.0)), Some(&admin), true).await);
    for (id, gone) in [(c, Some(&own)), (a, None), (b, Some(&shared))] {
        let r = send(&f.app, "DELETE", &format!("/api/meter/entries/{id}"), None, Some(&admin), true).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        if let Some(n) = gone {
            assert!(!dir.join(n).exists(), "{n} still there");
        }
        // Still referenced by `b` after `a` goes.
        assert_eq!(dir.join(&shared).exists(), id != b);
    }
}

#[tokio::test]
async fn loaded_voucher_delete_conflicts() {
    let f = fx();
    let (admin, user) = locked(&f).await;
    let v = id_of(&send(&f.app, "POST", "/api/meter/vouchers", Some(voucher(None)), Some(&user), true).await);
    let t = id_of(&send(&f.app, "POST", "/api/meter/entries", Some(topup(40.0, Some(v))), Some(&user), true).await);
    let r = send(&f.app, "DELETE", &format!("/api/meter/vouchers/{v}"), None, Some(&user), true).await;
    is(&r, 403, "admins only");
    let r = send(&f.app, "DELETE", &format!("/api/meter/vouchers/{v}"), None, Some(&admin), true).await;
    is(&r, 409, "this voucher was loaded; delete the top-up first");
    let r = send(&f.app, "DELETE", &format!("/api/meter/entries/{t}"), None, Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = send(&f.app, "DELETE", &format!("/api/meter/vouchers/{v}"), None, Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = send(&f.app, "DELETE", &format!("/api/meter/vouchers/{v}"), None, Some(&admin), true).await;
    is(&r, 404, "no such voucher");
}

#[tokio::test]
async fn voucher_token_checked_and_edited() {
    let f = fx();
    let (admin, _) = locked(&f).await;
    for bad in ["1234", "0000-1111 2222-3333 678", "0000-1111 2222-3333 67890", "0000-1111 2222-3333 678x", ""] {
        let r = send(&f.app, "POST", "/api/meter/vouchers", Some(voucher(Some(bad))), Some(&admin), true).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", r.body);
    }
    let mut old = voucher(None);
    old["purchased_ms"] = json!(now_ms() - 366 * 86_400_000);
    let mut long_vendor = voucher(None);
    long_vendor["vendor"] = json!("v".repeat(501));
    let mut long_note = voucher(None);
    long_note["note"] = json!("n".repeat(501));
    for bad in [old, long_vendor, long_note] {
        let r = send(&f.app, "POST", "/api/meter/vouchers", Some(bad.clone()), Some(&admin), true).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", r.body);
    }
    let v = id_of(&send(&f.app, "POST", "/api/meter/vouchers", Some(voucher(Some(TOKEN))), Some(&admin), true).await);
    let mut long_vendor = voucher(None);
    long_vendor["vendor"] = json!("v".repeat(501));
    let r = send(&f.app, "PUT", &format!("/api/meter/vouchers/{v}"), Some(long_vendor), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert_eq!(view(&f, Some(&admin)).await["vouchers"][0]["token"], "00001111222233336789");
    let mut body = voucher(None);
    body["kwh"] = json!(41.5);
    let r = send(&f.app, "PUT", &format!("/api/meter/vouchers/{v}"), Some(body.clone()), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let got = view(&f, Some(&admin)).await;
    assert_eq!((got["vouchers"][0]["kwh"].clone(), got["vouchers"][0]["token"].clone()), (json!(41.5), Value::Null));
    body["token"] = json!("12");
    let r = send(&f.app, "PUT", &format!("/api/meter/vouchers/{v}"), Some(body), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    let r = send(&f.app, "PUT", "/api/meter/vouchers/999", Some(voucher(None)), Some(&admin), true).await;
    is(&r, 404, "no such voucher");
}

#[tokio::test]
async fn token_masked_for_user() {
    let f = fx();
    let (admin, user) = locked(&f).await;
    id_of(&send(&f.app, "POST", "/api/meter/vouchers", Some(voucher(Some(TOKEN))), Some(&user), true).await);
    let r = send(&f.app, "GET", "/api/meter", None, Some(&user), false).await;
    assert!(!r.body.contains("0000111122223333"), "{}", r.body);
    assert_eq!(serde_json::from_str::<Value>(&r.body).unwrap()["vouchers"][0]["token"], "•••• 6789");
    assert_eq!(view(&f, Some(&admin)).await["vouchers"][0]["token"], "00001111222233336789");
}

#[tokio::test]
async fn token_masked_when_open() {
    let f = fx();
    id_of(&send(&f.app, "POST", "/api/meter/vouchers", Some(voucher(Some(TOKEN))), None, true).await);
    assert_eq!(view(&f, None).await["vouchers"][0]["token"], "•••• 6789");
}

#[tokio::test]
async fn settings_validation() {
    let f = fx();
    let (admin, user) = locked(&f).await;
    let good = json!({"enabled": true, "floor_kwh": 80.0, "warn_days": 7.0, "remind_days": 3.0});
    let r = send(&f.app, "PUT", "/api/meter/settings", Some(good.clone()), Some(&user), true).await;
    is(&r, 403, "admins only");
    for (k, v) in [
        ("remind_days", json!(8.0)),
        ("remind_days", json!(0.0)),
        ("remind_days", json!(7.0)),
        ("warn_days", json!(31.0)),
        ("floor_kwh", json!(-1.0)),
        ("floor_kwh", json!(2001.0)),
    ] {
        let mut b = good.clone();
        b[k] = v.clone();
        let r = send(&f.app, "PUT", "/api/meter/settings", Some(b), Some(&admin), true).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{k} {v}: {}", r.body);
    }
    let r = send(&f.app, "PUT", "/api/meter/settings", Some(good), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut edge = json!({"enabled": false, "floor_kwh": null, "warn_days": 30.0, "remind_days": 0.5});
    let r = send(&f.app, "PUT", "/api/meter/settings", Some(edge.clone()), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(view(&f, Some(&admin)).await["settings"], edge);
    edge["floor_kwh"] = json!(2000.0);
    let r = send(&f.app, "PUT", "/api/meter/settings", Some(edge), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[tokio::test]
async fn edit_replacing_a_photo_removes_the_old_one() {
    let f = fx();
    let (admin, _) = locked(&f).await;
    let dir = f.state.meter_photos.clone();
    let (a, b, c, shared) = (
        upload(&f, Some(&admin), JPEG).await,
        upload(&f, Some(&admin), JPEG).await,
        upload(&f, Some(&admin), JPEG).await,
        upload(&f, Some(&admin), JPEG).await,
    );
    let with = |mut body: Value, photo: &str| {
        body["photo"] = json!(photo);
        body
    };
    let e = id_of(&send(&f.app, "POST", "/api/meter/entries", Some(with(reading(50.0), &a)), Some(&admin), true).await);
    let other = id_of(&send(&f.app, "POST", "/api/meter/entries", Some(with(reading(40.0), &shared)), Some(&admin), true).await);
    // Same photo kept: nothing removed.
    let r = send(&f.app, "PUT", &format!("/api/meter/entries/{e}"), Some(with(reading(51.0), &a)), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(dir.join(&a).exists());
    // Replaced: the old file goes.
    let r = send(&f.app, "PUT", &format!("/api/meter/entries/{e}"), Some(with(reading(51.0), &shared)), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(!dir.join(&a).exists());
    // Still referenced by the other entry: kept.
    let r = send(&f.app, "PUT", &format!("/api/meter/entries/{e}"), Some(reading(51.0)), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(dir.join(&shared).exists());
    let r = send(&f.app, "PUT", &format!("/api/meter/entries/{other}"), Some(reading(40.0)), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(!dir.join(&shared).exists());
    // A refused edit removes nothing.
    let v = id_of(&send(&f.app, "POST", "/api/meter/vouchers", Some(with(voucher(None), &b)), Some(&admin), true).await);
    let r = send(&f.app, "PUT", &format!("/api/meter/vouchers/{v}"), Some(with(voucher(Some("12")), &c)), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert!(dir.join(&b).exists());
    // Vouchers too.
    let r = send(&f.app, "PUT", &format!("/api/meter/vouchers/{v}"), Some(with(voucher(None), &c)), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(!dir.join(&b).exists() && dir.join(&c).exists());
}

#[tokio::test]
async fn too_many_unattached_photos_is_429() {
    let f = fx();
    let (_, user) = locked(&f).await;
    let names: Vec<String> = {
        let mut v = Vec::new();
        for _ in 0..crate::meter::photos::UNATTACHED_MAX {
            v.push(upload(&f, Some(&user), JPEG).await);
        }
        v
    };
    let (status, _, _, body) = raw(&f, "POST", "/api/meter/photos", Some(&user), Some("image/jpeg"), JPEG.to_vec()).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["error"], "too many photos waiting to be attached; save or discard them first");
    // Attaching one makes room.
    let mut b = reading(50.0);
    b["photo"] = json!(names[0]);
    id_of(&send(&f.app, "POST", "/api/meter/entries", Some(b), Some(&user), true).await);
    upload(&f, Some(&user), JPEG).await;
    // An unattached photo over a day old is swept by the next upload.
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(25 * 3600);
    let path = f.state.meter_photos.join(&names[1]);
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(old).unwrap();
    upload(&f, Some(&user), JPEG).await;
    assert!(!path.exists());
    assert!(f.state.meter_photos.join(&names[0]).exists());
}

/// A save the network held up and the user sent again arrives twice: the copy is not stored.
#[tokio::test]
async fn a_repeated_entry_is_stored_once() {
    let f = fx();
    let (admin, _) = locked(&f).await;
    let e = json!({"ts_ms": now_ms() - 60_000, "kind": "reading", "balance_kwh": 79.04});
    let id = id_of(&send(&f.app, "POST", "/api/meter/entries", Some(e.clone()), Some(&admin), true).await);
    let r = send(&f.app, "POST", "/api/meter/entries", Some(e.clone()), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let body: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!((body["id"].as_i64(), body["duplicate"].as_bool()), (Some(id), Some(true)));
    assert_eq!(view(&f, Some(&admin)).await["entries"].as_array().unwrap().len(), 1);
    // another number at the same time is a new entry
    let mut other = e.clone();
    other["balance_kwh"] = json!(79.05);
    assert_ne!(id_of(&send(&f.app, "POST", "/api/meter/entries", Some(other), Some(&admin), true).await), id);
    // a repeated top-up of a loaded voucher returns the first, not a conflict
    let v = id_of(&send(&f.app, "POST", "/api/meter/vouchers", Some(voucher(None)), Some(&admin), true).await);
    let t = topup(40.0, Some(v));
    let first = id_of(&send(&f.app, "POST", "/api/meter/entries", Some(t.clone()), Some(&admin), true).await);
    let r = send(&f.app, "POST", "/api/meter/entries", Some(t), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(serde_json::from_str::<Value>(&r.body).unwrap()["id"].as_i64(), Some(first));
}

#[tokio::test]
async fn a_repeated_voucher_is_stored_once() {
    let f = fx();
    let (admin, _) = locked(&f).await;
    let v = voucher(Some(TOKEN));
    let id = id_of(&send(&f.app, "POST", "/api/meter/vouchers", Some(v.clone()), Some(&admin), true).await);
    let r = send(&f.app, "POST", "/api/meter/vouchers", Some(v.clone()), Some(&admin), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let body: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!((body["id"].as_i64(), body["duplicate"].as_bool()), (Some(id), Some(true)));
    assert_eq!(view(&f, Some(&admin)).await["vouchers"].as_array().unwrap().len(), 1);
    let mut other = v.clone();
    other["amount_rand"] = json!(101.0);
    assert_ne!(id_of(&send(&f.app, "POST", "/api/meter/vouchers", Some(other), Some(&admin), true).await), id);
}
