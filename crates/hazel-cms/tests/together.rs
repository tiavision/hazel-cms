//! Page trees, languages, publishing, types, shared fields and the trash, all at once: long random series of what editors
//! do, and after each step the rules that must hold whatever came before. A failure names its seed and the steps.

mod common;

use std::collections::{BTreeMap, HashMap};

use axum::Router;
use common::*;
use hazel_cms::{Cms, Database, Model};
use http::{Method, StatusCode};
use serde_json::{Value, json};

const DOCS: &str = "
kind: tree
title_field: title
slug_field: slug
localized: true
fields:
  title: { type: string, required: true }
  slug: { type: string }
  owner: { type: string, x-cms-localized: false }
types:
  page: { label: Page }
  faq: { label: FAQ }
default_type: page
";
const ENTRIES: &str = "/admin/api/collections/docs/entries";
const TRASH: &str = "/admin/api/collections/docs/trash";
const LOCALES: [&str; 2] = ["en", "de"];
/// Few, so that they clash now and then.
const SLUGS: [&str; 6] = ["a", "b", "c", "d", "a-b", "a-2"];

/// The same numbers for the same seed, everywhere.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % sides
    }

    fn pick<'a, T>(&mut self, of: &'a [T]) -> &'a T {
        &of[self.roll(of.len())]
    }
}

/// A page's version in a language: the draft, and what the public gets.
#[derive(Clone, Debug, PartialEq)]
struct Version {
    draft: Value,
    public: Option<Value>,
}

type State = BTreeMap<(String, &'static str), Version>;

struct Walk {
    app: Router,
    _dir: tempfile::TempDir,
    dice: Dice,
    ids: Vec<String>,
    /// Who was last online at an address.
    addresses: HashMap<(&'static str, String), String>,
    steps: Vec<String>,
    /// How often each kind of step went through.
    done: BTreeMap<&'static str, usize>,
}

impl Walk {
    async fn new(seed: u64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let cms = Cms::builder()
            .models(vec![Model::from_yaml("docs", DOCS).unwrap()])
            .locales(LOCALES)
            .database(Database::path(dir.path().join("cms.db")))
            .identity(TestIdentity)
            .build()
            .await
            .unwrap();
        Walk {
            app: cms.router(),
            _dir: dir,
            dice: Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
            ids: Vec::new(),
            addresses: HashMap::new(),
            steps: vec![format!("seed {seed}")],
            done: BTreeMap::new(),
        }
    }

    fn told(&self) -> String {
        self.steps.join("\n")
    }

    async fn state(&self) -> State {
        let mut out = State::new();
        for id in &self.ids {
            for l in LOCALES {
                let r = get(&self.app, &format!("{ENTRIES}/{id}?locale={l}")).await;
                if r.status == StatusCode::NOT_FOUND {
                    continue;
                }
                assert_eq!(r.status, StatusCode::OK, "{}\n{}", r.body, self.told());
                let online = get(&self.app, &format!("/api/v1/docs/{id}?locale={l}")).await;
                let expected = match r.body["status"] == json!("published") {
                    true => StatusCode::OK,
                    false => StatusCode::NOT_FOUND,
                };
                assert_eq!(online.status, expected, "{}\n{}\n{}", online.body, r.body, self.told());
                let public = (online.status == StatusCode::OK).then_some(online.body);
                out.insert((id.clone(), l), Version { draft: r.body, public });
            }
        }
        out
    }

    /// One thing an editor does; the status of the answer.
    async fn step(&mut self, state: &State) -> StatusCode {
        let locale = *self.dice.pick(&LOCALES);
        let slug = *self.dice.pick(&SLUGS);
        let parent = match self.dice.roll(3) {
            0 => Value::Null,
            _ if self.ids.is_empty() => Value::Null,
            _ => json!(self.dice.pick(&self.ids)),
        };
        let owner = ["ops", "hr"][self.dice.roll(2)];
        let kind = ["page", "faq"][self.dice.roll(2)];
        let what = if self.ids.len() < 3 { 0 } else { self.dice.roll(16) };
        let id = if self.ids.is_empty() {
            String::new()
        } else {
            self.dice.pick(&self.ids).clone()
        };
        // Mostly a version that is there, or for a translation one that is not.
        let there = state.contains_key(&(id.clone(), locale));
        let locale = match (11..=12).contains(&what) == there && self.dice.roll(8) > 0 {
            true => LOCALES[(locale == LOCALES[0]) as usize],
            false => locale,
        };
        let page = format!("{ENTRIES}/{id}");
        let (name, method, uri, body) = match what {
            0 if self.ids.len() < 8 => (
                "create",
                Method::POST,
                format!("{ENTRIES}?locale={locale}"),
                json!({ "data": { "title": slug, "slug": slug }, "parent_id": parent }),
            ),
            0..=2 => (
                "rename",
                Method::PATCH,
                format!("{page}?locale={locale}"),
                json!({ "data": { "slug": slug } }),
            ),
            3 => (
                "move",
                Method::POST,
                format!("{page}/move?locale={locale}"),
                json!({ "parent_id": parent }),
            ),
            4 => (
                "save it all",
                Method::PATCH,
                format!("{page}?locale={locale}"),
                json!({ "data": { "slug": slug, "owner": owner }, "parent_id": parent, "type": kind }),
            ),
            5..=8 => (
                "publish",
                Method::POST,
                format!("{page}/publish?locale={locale}"),
                json!({}),
            ),
            9..=10 => (
                "unpublish",
                Method::POST,
                format!("{page}/unpublish?locale={locale}"),
                json!({}),
            ),
            11..=12 => (
                "translate",
                Method::POST,
                format!("{page}/translations"),
                json!({ "locale": locale }),
            ),
            13 => ("delete", Method::DELETE, format!("{page}?locale={locale}"), json!({})),
            _ => {
                let items = get(&self.app, TRASH).await.body["items"].as_array().unwrap().clone();
                if items.is_empty() {
                    return StatusCode::CONTINUE;
                }
                let item = self.dice.pick(&items)["id"].as_str().unwrap().to_owned();
                ("restore", Method::POST, format!("{TRASH}/{item}/restore"), json!({}))
            }
        };
        let r = send(&self.app, method, &uri, Some(body.clone()), &[]).await;
        self.steps.push(format!("{name} {uri} {body}: {}", r.status));
        assert!(!r.status.is_server_error(), "{}\n{}", r.body, self.told());
        if r.status.is_success() {
            *self.done.entry(name).or_default() += 1;
        }
        if name == "create" && r.status.is_success() {
            self.ids.push(r.body["id"].as_str().unwrap().to_owned());
        }
        r.status
    }

    /// What holds after every step.
    async fn check(&mut self, state: &State) {
        let told = self.told();
        let at = |id: &str, l: &'static str| state.get(&(id.to_owned(), l));
        let slug_of = |id: &str, l: &'static str| {
            let v = at(id, l).or_else(|| at(id, "en")).or_else(|| at(id, "de"))?;
            v.draft["slug"].as_str().map(str::to_owned)
        };
        let mut online: HashMap<(&'static str, String), String> = HashMap::new();
        for ((id, l), v) in state {
            // The tree, the type and the shared field are one for all languages.
            for other in LOCALES.iter().filter_map(|o| at(id, o)) {
                for shared in ["parent_id", "type"] {
                    assert_eq!(v.draft[shared], other.draft[shared], "{shared} of {id}\n{told}");
                }
                assert_eq!(v.draft["data"]["owner"], other.draft["data"]["owner"], "{id}\n{told}");
            }
            // A draft's path is the slugs of the pages above it, in its language where they have it.
            let mut path = vec![slug_of(id, l).unwrap()];
            let mut up = v.draft["parent_id"].as_str();
            while let Some(p) = up {
                path.push(slug_of(p, l).unwrap_or_else(|| panic!("{id} is below {p}, which is gone\n{told}")));
                up = LOCALES.iter().find_map(|o| at(p, o)).unwrap().draft["parent_id"].as_str();
            }
            path.reverse();
            assert_eq!(v.draft["path"], path.join("/"), "the draft of {id} in {l}\n{told}");

            // A public path is that of the published page above it, and the slug.
            let Some(public) = &v.public else { continue };
            let (path, slug) = (public["path"].as_str().unwrap(), public["slug"].as_str().unwrap());
            let above = public["parent_id"]
                .as_str()
                .and_then(|p| at(p, l))
                .and_then(|p| p.public.as_ref());
            if let Some(above) = above {
                let expected = format!("{}/{slug}", above["path"].as_str().unwrap());
                assert_eq!(path, expected, "{id} online in {l}\n{told}");
            } else {
                assert_eq!(path.rsplit('/').next(), Some(slug), "{id} online in {l}\n{told}");
            }
            // Right after it was published, both are the same.
            if v.draft["changed"] == false && above.is_some() {
                assert_eq!(public["slug"], v.draft["slug"], "{id} in {l} is up to date\n{told}");
            }
            let before = online.insert((l, path.to_owned()), id.clone());
            assert_eq!(before, None, "two pages at {path} in {l}\n{told}");
        }
        self.addresses.extend(online.clone());

        // Each address that ever was online leads to the page there, or else to the last one that was.
        for ((l, path), last) in &self.addresses {
            let r = get(&self.app, &format!("/api/v1/docs/by-path?path={path}&locale={l}")).await;
            let here = online.get(&(*l, path.clone()));
            match at(last, l).and_then(|v| v.public.as_ref()) {
                Some(public) => {
                    assert_eq!(r.status, StatusCode::OK, "{path} in {l}: {}\n{told}", r.body);
                    assert_eq!(r.body["id"], json!(last), "{path} in {l}\n{told}");
                    assert_eq!(r.body["path"], public["path"], "{path} in {l}\n{told}");
                    let moved = if here.is_some() { Value::Null } else { json!(path) };
                    assert_eq!(r.body["moved_from"], moved, "{path} in {l}\n{told}");
                }
                None => assert_eq!(r.status, StatusCode::NOT_FOUND, "{path} in {l}: {}\n{told}", r.body),
            }
        }
    }
}

async fn walk(seed: u64, steps: usize) -> BTreeMap<&'static str, usize> {
    let mut w = Walk::new(seed).await;
    let mut before = w.state().await;
    for _ in 0..steps {
        let status = w.step(&before).await;
        let after = w.state().await;
        if status.is_client_error() {
            assert_eq!(after, before, "a refused step changed something\n{}", w.told());
        }
        w.check(&after).await;
        before = after;
    }
    w.done
}

#[tokio::test(flavor = "multi_thread")]
async fn whatever_editors_do_to_a_tree_in_two_languages() {
    let number = |name: &str, or: u64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
    // More of them: `WALK_SEEDS=500 cargo test --test together`; one of them: `WALK_FIRST=17 WALK_SEEDS=1`.
    let (first, seeds, steps) = (
        number("WALK_FIRST", 1),
        number("WALK_SEEDS", 12),
        number("WALK_STEPS", 60),
    );
    let mut walks = tokio::task::JoinSet::new();
    for seed in first..first + seeds {
        walks.spawn(walk(seed, steps as usize));
    }
    let mut done: BTreeMap<&str, usize> = BTreeMap::new();
    while let Some(one) = walks.join_next().await {
        for (name, n) in one.unwrap() {
            *done.entry(name).or_default() += n;
        }
    }
    // Each kind of step went through, so that the rules were put to the test.
    if seeds >= 12 {
        assert_eq!(done.len(), 9, "{done:?}");
    }
    println!("{done:?}");
}
