use std::fmt::Debug;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::Registry;
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

use crate::contracts::event_contract;

type Record = Map<String, Value>;

#[derive(Clone, Default)]
pub struct LogCapture {
    records: Arc<Mutex<Vec<Record>>>,
    stalls: Arc<Mutex<Vec<Stall>>>,
}

struct Stall {
    instance: String,
    event: String,
    field: String,
    value: String,
    pause: Duration,
}

impl Stall {
    fn matches(&self, record: &Record) -> bool {
        let text = |key: &str| record.get(key).and_then(Value::as_str);
        text("instance") == Some(self.instance.as_str())
            && text("event") == Some(self.event.as_str())
            && text(&self.field) == Some(self.value.as_str())
    }
}

static CAPTURE: OnceLock<LogCapture> = OnceLock::new();

pub fn capture() -> LogCapture {
    CAPTURE
        .get_or_init(|| {
            let capture = LogCapture::default();
            let subscriber = Registry::default().with(CaptureLayer(capture.clone()));
            tracing::subscriber::set_global_default(subscriber)
                .expect("no other global tracing subscriber is installed in this test binary");
            capture
        })
        .clone()
}

impl LogCapture {
    pub fn stall_once(&self, instance: &str, event: &str, (field, value): (&str, &str), pause: Duration) {
        self.stalls.lock().expect("log capture stalls mutex poisoned").push(Stall {
            instance: instance.to_string(),
            event: event.to_string(),
            field: field.to_string(),
            value: value.to_string(),
            pause,
        });
    }

    fn take_stall(&self, record: &Record) -> Option<Duration> {
        let mut stalls = self.stalls.lock().expect("log capture stalls mutex poisoned");
        let at = stalls.iter().position(|stall| stall.matches(record))?;
        Some(stalls.remove(at).pause)
    }

    pub fn events(&self, instance: &str) -> Vec<Record> {
        self.records
            .lock()
            .expect("log capture mutex poisoned")
            .iter()
            .filter(|record| record.get("instance").and_then(Value::as_str) == Some(instance))
            .cloned()
            .collect()
    }

    pub fn named(&self, instance: &str, event: &str) -> Vec<Record> {
        self.events(instance)
            .into_iter()
            .filter(|record| record.get("event").and_then(Value::as_str) == Some(event))
            .collect()
    }

    pub fn wait_for(&self, instance: &str, event: &str, timeout: Duration) -> Record {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(record) = self.named(instance, event).into_iter().next() {
                return record;
            }
            if Instant::now() >= deadline {
                let seen: Vec<String> = self
                    .events(instance)
                    .iter()
                    .filter_map(|record| record.get("event").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect();
                panic!(
                    "event {event} for instance {instance} not seen within {timeout:?}; seen: {seen:?}"
                );
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

pub fn assert_event_contract(record: &Record, name: &str) {
    let (level, fields) = event_contract(name);
    assert_eq!(
        record.get("event").and_then(Value::as_str),
        Some(name),
        "record is not event {name}: {record:?}"
    );
    assert_eq!(
        record.get("level").and_then(Value::as_str),
        Some(level.as_str()),
        "event {name} has the wrong level: {record:?}"
    );
    for field in fields.iter().map(String::as_str).chain(["instance"]) {
        assert!(
            record.contains_key(field),
            "event {name} lacks field {field}: {record:?}"
        );
    }
}

struct CaptureLayer(LogCapture);

pub fn event_record(event: &Event<'_>) -> Record {
    let mut fields = Fields(Map::new());
    event.record(&mut fields);
    fields.0.insert(
        "level".to_string(),
        Value::String(event.metadata().level().as_str().to_ascii_lowercase()),
    );
    fields.0
}

impl<S: Subscriber> Layer<S> for CaptureLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let record = event_record(event);
        let stall = self.0.take_stall(&record);
        self.0
            .records
            .lock()
            .expect("log capture mutex poisoned")
            .push(record);
        if let Some(pause) = stall {
            thread::sleep(pause);
        }
    }
}

struct Fields(Record);

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.0
            .insert(field.name().to_string(), Value::String(value.to_string()));
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.0.insert(field.name().to_string(), Value::from(value));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.0.insert(field.name().to_string(), Value::from(value));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.0.insert(field.name().to_string(), Value::from(value));
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.0.insert(field.name().to_string(), Value::from(value));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        self.0.insert(
            field.name().to_string(),
            Value::String(format!("{value:?}")),
        );
    }
}
