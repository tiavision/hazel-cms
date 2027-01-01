//! Lists of upcoming or past entries (`upcoming`, `past`) and comparisons with a bound
//! (`filter[field][after]`, `filter[field][before]`), with `now` and `today` worked out by the
//! server in its time zone.

mod common;

use std::sync::OnceLock;

use common::*;
use http::{Method, StatusCode};
use jiff::{Timestamp, ToSpan, tz::TimeZone};
use serde_json::{Value, json};

/// The CMS's time zone: one in which no day begins or ends while the tests run, or a few minutes before.
fn cms_zone() -> &'static str {
    static ZONE: OnceLock<&str> = OnceLock::new();
    ZONE.get_or_init(|| {
        let tokyo = Timestamp::now().to_zoned_datetime(TimeZone::get("Asia/Tokyo").unwrap());
        match tokyo.hour() {
            4..20 => "Asia/Tokyo",
            _ => "America/Los_Angeles",
        }
    })
}
const SHOWS: &str = "/admin/api/collections/shows/entries";

async fn cms() -> (hazel_cms::Cms, axum::Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let cms = hazel_cms::Cms::builder()
        .models_dir(models_dir())
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .identity(TestIdentity)
        .time_zone(cms_zone())
        .build()
        .await
        .unwrap();
    let app = cms.router();
    let def = json!({
        "label": "Shows",
        "kind": "collection",
        "title_field": "title",
        "fields": {
            "title": { "type": "string", "minLength": 1, "required": true },
            "starts_at": { "type": "string", "format": "date-time" },
            "ends_at": { "type": "string", "format": "date-time" },
            "day": { "type": "string", "format": "date" },
            "price": { "type": "number" }
        }
    });
    let r = send(&app, Method::PUT, "/admin/api/models/shows", Some(def), &[]).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    (cms, app, dir)
}

async fn publish(app: &axum::Router, data: Value) {
    let r = post(app, SHOWS, json!({ "data": data })).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let id = r.body["id"].as_str().unwrap().to_owned();
    let r = post(app, &format!("{SHOWS}/{id}/publish"), json!(null)).await;
    assert!(r.status.is_success(), "{}", r.body);
}

async fn titles(app: &axum::Router, query: &str) -> Vec<String> {
    let r = get(app, &format!("/api/v1/shows?{query}")).await;
    assert_eq!(r.status, StatusCode::OK, "{query}: {}", r.body);
    r.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["data"]["title"].as_str().unwrap().to_owned())
        .collect()
}

fn at(t: Timestamp) -> String {
    t.to_string()
}

#[tokio::test]
async fn upcoming_and_past_follow_end_time_or_end_of_start_day() {
    let (_cms, app, _dir) = cms().await;
    let now = Timestamp::now();
    let zone = TimeZone::get(cms_zone()).unwrap();
    let start_of_today = now.to_zoned_datetime(zone).start_of_day().unwrap().timestamp();
    let shows = [
        ("In two days", now + 48.hours(), None),
        ("Three days ago", now - 72.hours(), None),
        ("Runs until tomorrow", now - 48.hours(), Some(now + 24.hours())),
        ("Just ended", now - 2.minutes(), Some(now - 1.minute())),
        ("Earlier today", start_of_today + 1.minute(), None),
        ("Late yesterday", start_of_today - 1.minute(), None),
    ];
    for (title, start, end) in shows {
        let mut data = json!({ "title": title, "starts_at": at(start) });
        if let Some(end) = end {
            data["ends_at"] = json!(at(end));
        }
        publish(&app, data).await;
    }
    // Written with an offset instead of `Z`: compared as the same point in time.
    let elsewhere = (now + 96.hours()).to_zoned_datetime(TimeZone::get(cms_zone()).unwrap());
    publish(
        &app,
        json!({ "title": "Written with an offset", "starts_at": elsewhere.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string() }),
    )
    .await;
    publish(&app, json!({ "title": "No date yet" })).await;

    // Soonest first; an entry without an end is upcoming for the rest of its day.
    assert_eq!(
        titles(&app, "upcoming=starts_at,ends_at").await,
        [
            "Runs until tomorrow",
            "Earlier today",
            "In two days",
            "Written with an offset"
        ]
    );
    // Latest first.
    assert_eq!(
        titles(&app, "past=starts_at,ends_at").await,
        ["Just ended", "Late yesterday", "Three days ago"]
    );
    // Without an end field, only the start day counts.
    assert_eq!(
        titles(&app, "upcoming=starts_at").await,
        ["Earlier today", "Just ended", "In two days", "Written with an offset"]
    );
    // An explicit sort wins.
    assert_eq!(
        titles(&app, "upcoming=starts_at,ends_at&sort=-starts_at&limit=2").await,
        ["Written with an offset", "In two days"]
    );

    // Plain comparisons with `now`, `today` and a fixed time.
    assert_eq!(
        titles(&app, "filter[starts_at][after]=now&sort=starts_at").await,
        ["In two days", "Written with an offset"]
    );
    assert_eq!(titles(&app, "filter[ends_at][before]=now").await, ["Just ended"]);
    let since = at(now - 50.hours());
    let mut got = titles(
        &app,
        &format!("filter[starts_at][after]={since}&filter[starts_at][before]=today"),
    )
    .await;
    got.sort();
    assert_eq!(got, ["Late yesterday", "Runs until tomorrow"]);
}

#[tokio::test]
async fn dates_and_numbers_compare_too() {
    let (_cms, app, _dir) = cms().await;
    let today = Timestamp::now()
        .to_zoned_datetime(TimeZone::get(cms_zone()).unwrap())
        .date();
    for (title, day, price) in [
        ("Yesterday", today.yesterday().unwrap(), 10),
        ("Today", today, 25),
        ("Next week", today + 7.days(), 40),
    ] {
        publish(&app, json!({ "title": title, "day": day.to_string(), "price": price })).await;
    }
    assert_eq!(titles(&app, "upcoming=day").await, ["Today", "Next week"]);
    assert_eq!(titles(&app, "past=day").await, ["Yesterday"]);
    assert_eq!(titles(&app, "filter[day][after]=today").await, ["Next week"]);
    assert_eq!(titles(&app, "filter[day][before]=today").await, ["Yesterday"]);
    assert_eq!(
        titles(
            &app,
            &format!("filter[day][after]={}&sort=title", today.yesterday().unwrap())
        )
        .await,
        ["Next week", "Today"]
    );
    assert_eq!(
        titles(&app, "filter[price][after]=10&filter[price][before]=40.5&sort=title").await,
        ["Next week", "Today"]
    );

    for bad in [
        "filter[title][after]=a",
        "filter[price][after]=cheap",
        "filter[day][after]=soon",
        "filter[starts_at][after]=tomorrowish",
        "filter[day][around]=today",
        "upcoming=price",
        "upcoming=title",
        "upcoming=",
        "upcoming=day&past=day",
        "past=day,starts_at,ends_at",
    ] {
        let r = get(&app, &format!("/api/v1/shows?{bad}")).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", r.body);
    }
}

#[tokio::test]
async fn the_spec_describes_the_new_parameters() {
    let (_cms, app, _dir) = cms().await;
    let spec = get(&app, "/api/v1/openapi.json").await.body;
    let params = spec["paths"]["/api/v1/shows"]["get"]["parameters"]
        .as_array()
        .unwrap()
        .clone();
    let named = |n: &str| params.iter().find(|p| p["name"] == n).cloned();
    for n in [
        "filter[starts_at][after]",
        "filter[starts_at][before]",
        "filter[day][after]",
        "filter[price][before]",
    ] {
        assert!(named(n).is_some(), "{n}");
    }
    assert!(named("filter[title][after]").is_none());
    let upcoming = named("upcoming").unwrap();
    let choices = upcoming["schema"]["enum"].as_array().unwrap();
    assert!(choices.contains(&json!("starts_at")));
    assert!(choices.contains(&json!("starts_at,ends_at")));
    assert!(named("past").is_some());
}

#[tokio::test]
async fn an_unknown_time_zone_is_a_config_error() {
    let dir = tempfile::tempdir().unwrap();
    let err = hazel_cms::Cms::builder()
        .models_dir(models_dir())
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .time_zone("Mars/Olympus")
        .build()
        .await
        .err()
        .expect("fails");
    assert!(err.to_string().contains("time_zone"), "{err}");
}

#[tokio::test]
async fn times_are_in_order_whatever_offset_they_were_written_with() {
    let (_cms, app, _dir) = cms().await;
    // In the order of time; `c` and `d` are the same moment.
    for (title, at) in [
        ("d", "2099-05-01T09:30:00+02:00"),
        ("f", "2099-05-01t08:00:00z"),
        ("b", "2099-05-01T09:00:00+02:00"),
        ("a", "2099-04-30T23:00:00-05:00"),
        ("e", "2099-05-01T07:30:00.250Z"),
        ("c", "2099-05-01T07:30:00Z"),
    ] {
        publish(&app, json!({ "title": title, "starts_at": at })).await;
    }
    publish(&app, json!({ "title": "none" })).await;
    let all = ["a", "b", "d", "c", "e", "f"];
    assert_eq!(titles(&app, "upcoming=starts_at").await, all);
    assert_eq!(titles(&app, "sort=starts_at").await[1..], all);
    assert_eq!(
        titles(&app, "filter[starts_at][after]=2099-05-01T07:30:00Z&sort=starts_at").await,
        ["e", "f"]
    );

    // Page by page, nothing is left out or comes twice.
    for (sort, mut expected) in [("starts_at", all.to_vec()), ("-starts_at", all.to_vec())] {
        expected.insert(0, "none");
        if sort.starts_with('-') {
            expected.reverse();
        }
        for limit in [1, 2, 3] {
            let (mut seen, mut cursor) = (vec![], String::new());
            loop {
                let r = get(&app, &format!("/api/v1/shows?sort={sort}&limit={limit}{cursor}")).await;
                assert_eq!(r.status, StatusCode::OK, "{}", r.body);
                for i in r.body["items"].as_array().unwrap() {
                    seen.push(i["data"]["title"].as_str().unwrap().to_owned());
                }
                match r.body["next"].as_str() {
                    Some(c) => cursor = format!("&cursor={c}"),
                    None => break,
                }
            }
            assert_eq!(seen, expected, "{sort}, {limit} a page");
        }
    }
}
