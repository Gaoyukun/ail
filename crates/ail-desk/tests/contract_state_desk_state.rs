mod support;

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use ail_desk::{DeskHandle, Plane};
use ail_testkit::{HttpResponse, contract_yaml, http_send, temp_dir};
use serde_json::{Value, json};
use tokio::net::TcpStream;

use support::{Page, config, four_planes_toml, open_page, start};

const QUIET: Duration = Duration::from_millis(400);

struct Stage<'a> {
    root: &'a Path,
    instance: String,
    desk: Option<DeskHandle>,
    page: Option<Page>,
}

fn expand(path: &str) -> String {
    let mut out = String::new();
    let mut rest = path;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let end = rest[start..].find('>').expect("a <x*N> placeholder is closed") + start;
        let (letter, count) = rest[start + 1..end].split_once('*').expect("<x*N>");
        out.push_str(&letter.repeat(count.parse().expect("N is a number")));
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

fn matches(actual: &Value, expected: &Value) -> bool {
    match expected {
        Value::String(text) if text == "int" => actual.is_i64(),
        Value::Object(fields) => fields.iter().all(|(key, value)| matches(&actual[key], value)),
        Value::Array(items) => actual
            .as_array()
            .is_some_and(|actual| actual.len() == items.len() && actual.iter().zip(items).all(|(a, e)| matches(a, e))),
        other => actual == other,
    }
}

impl<'a> Stage<'a> {
    async fn open(root: &'a Path, instance: String) -> Stage<'a> {
        let mut stage = Stage {
            root,
            instance,
            desk: None,
            page: None,
        };
        stage.start().await;
        stage
    }

    async fn start(&mut self) {
        let desk = start(config(self.root, &self.instance, &four_planes_toml(&[]))).await;
        let control = desk.addrs(Plane::Control)[0];
        let mut page = open_page(control, None).await.unwrap_or_else(|status| panic!("/api/live answered {status}"));
        assert_eq!(page.expect("hello").await["t"], "hello");
        self.desk = Some(desk);
        self.page = Some(page);
    }

    async fn restart(&mut self) {
        self.page = None;
        self.desk.take().expect("a running desk").shutdown().await.expect("shut down the desk");
        self.start().await;
    }

    fn addr(&self, plane: Plane) -> SocketAddr {
        self.desk.as_ref().expect("a running desk").addrs(plane)[0]
    }

    async fn request(&self, step: &Value) -> HttpResponse {
        let (method, path) = step["req"].as_str().expect("req").split_once(' ').expect("<method> <path>");
        let path = expand(path);
        let plane = match step["plane"].as_str() {
            Some("readonly") => Plane::Readonly,
            _ => Plane::Control,
        };
        let addr = self.addr(plane);
        let body = match (&step["body"], &step["big"]) {
            (Value::Null, Value::Null) => None,
            (Value::Null, big) => {
                let size = big.as_u64().expect("big is a byte count") as usize;
                Some(json!({ "value": "a".repeat(size - 2) }).to_string())
            }
            (body, _) => Some(body.to_string()),
        };
        let origin = match step["origin"].as_str() {
            Some("other") => "http://other.example".to_string(),
            _ => format!("http://{addr}"),
        };
        let mut headers = vec![("Origin", origin.as_str())];
        if body.is_some() {
            headers.push(("Content-Type", "application/json"));
        }
        let tcp = TcpStream::connect(addr).await.unwrap_or_else(|e| panic!("connect {addr}: {e}"));
        http_send(tcp, &addr.to_string(), method, &path, &headers, body.unwrap_or_default().as_bytes()).await
    }

    async fn before(&mut self, step: &Value) {
        if step["restart"] == json!(true) {
            self.restart().await;
            return;
        }
        if let Some(namespace) = step["fill"].as_str() {
            let count = step["count"].as_u64().expect("count");
            for n in 1..=count {
                let response = self
                    .request(&json!({ "req": format!("PUT /api/state/{namespace}/o/k{n}"), "body": { "value": 1 } }))
                    .await;
                assert_eq!(response.status, 200, "fill {namespace} #{n}: {}", response.body);
            }
            return;
        }
        let response = self.request(step).await;
        assert!((200..300).contains(&response.status), "before {step}: {} {}", response.status, response.body);
    }

    async fn notices(&mut self) -> Vec<Value> {
        let page = self.page.as_mut().expect("a connected page");
        page.collect(QUIET, |message| message["t"] == "changed" && message["kind"] == "desk_state")
            .await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_state_every_case_of_state_http_yaml() {
    let contract = contract_yaml("state/http.yaml");
    let cases: Value = serde_json::to_value(&contract["cases"]).expect("cases as JSON");
    let cases = cases.as_array().expect("cases list");
    assert!(cases.len() >= 40, "state/http.yaml has its cases");
    for (index, case) in cases.iter().enumerate() {
        let name = case["name"].as_str().expect("case name");
        let root = temp_dir();
        let mut stage = Stage::open(root.path(), format!("dev-state-{index}")).await;
        let input = &case["input"];
        for step in input["before"].as_array().into_iter().flatten() {
            stage.before(step).await;
        }
        let expect = &case["expect"];
        if expect["notices"].is_array() {
            stage.notices().await;
        }
        let mut step = input["do"].clone();
        if let Some(plane) = input["plane"].as_str() {
            step["plane"] = json!(plane);
        }
        if step["restart"] == json!(true) {
            stage.restart().await;
        } else if let Some(parallel) = step["parallel"].as_array() {
            let (first, second) = tokio::join!(stage.request(&parallel[0]), stage.request(&parallel[1]));
            let mut statuses = vec![first.status, second.status];
            statuses.sort();
            let mut wanted: Vec<u16> = serde_json::from_value(expect["statuses"].clone()).expect("statuses");
            wanted.sort();
            assert_eq!(statuses, wanted, "{name}: {} / {}", first.body, second.body);
        } else {
            let response = stage.request(&step).await;
            if let Some(status) = expect["status"].as_u64() {
                assert_eq!(u64::from(response.status), status, "{name}: {}", response.body);
            }
            if let Some(code) = expect["error"].as_str() {
                assert_eq!(response.json()["code"], json!(code), "{name}: {}", response.body);
            }
            if !expect["body"].is_null() {
                let body = response.json();
                assert!(matches(&body, &expect["body"]), "{name}: body {body} is not {}", expect["body"]);
            }
        }
        if let Some(wanted) = expect["notices"].as_array() {
            let got = stage.notices().await;
            let got: Vec<Value> = got
                .into_iter()
                .map(|message| json!({ "t": message["t"], "kind": message["kind"], "id": message["id"] }))
                .collect();
            assert_eq!(&got, wanted, "{name}: notices");
        }
        for read in expect["reads"].as_array().into_iter().flatten() {
            let response = stage.request(read).await;
            assert_eq!(response.status, 200, "{name}: {} {}", read["req"], response.body);
            let body = response.json();
            assert!(matches(&body, &read["body"]), "{name}: {} gave {body}, not {}", read["req"], read["body"]);
        }
        stage.page = None;
        stage.desk.take().expect("a running desk").shutdown().await.expect("shut down the desk");
    }
}
