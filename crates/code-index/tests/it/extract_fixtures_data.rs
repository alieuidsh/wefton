//! Hand-written multi-language source trees and answer keys (`extract_fixtures`):
//! Rust, Python, TypeScript/JavaScript, and Go (paired with `extract_fixtures_data_b.rs`).

use wefton_code_index::structure::{EdgeKind, SymbolKind};

use crate::extract_fixtures_data_b::{c_fixture, cpp_fixture, csharp_fixture, java_fixture};

pub struct ExpectedDef {
    pub path: &'static str,
    pub name: &'static str,
    pub kind: SymbolKind,
}

pub struct ExpectedEdge {
    pub from_path: &'static str,
    pub to_name: &'static str,
    pub kind: EdgeKind,
}

pub struct LanguageFixture {
    pub language: &'static str,
    pub files: &'static [(&'static str, &'static str)],
    pub expected_defs: Vec<ExpectedDef>,
    pub expected_edges: Vec<ExpectedEdge>,
}

pub fn def(path: &'static str, name: &'static str, kind: SymbolKind) -> ExpectedDef {
    ExpectedDef { path, name, kind }
}

pub fn edge(from_path: &'static str, to_name: &'static str, kind: EdgeKind) -> ExpectedEdge {
    ExpectedEdge {
        from_path,
        to_name,
        kind,
    }
}

pub fn all_language_fixtures() -> Vec<LanguageFixture> {
    vec![
        rust_fixture(),
        python_fixture(),
        typescript_javascript_fixture(),
        go_fixture(),
        java_fixture(),
        c_fixture(),
        cpp_fixture(),
        csharp_fixture(),
    ]
}

fn rust_fixture() -> LanguageFixture {
    LanguageFixture {
        language: "rust",
        files: &[
            (
                "src/service.rs",
                r#"pub const MAX_RETRIES: u32 = 3;

pub trait Engine {
    fn execute(&self) -> u32;
}

pub enum Mode {
    Fast,
    Safe,
}

pub type WorkerId = u64;

pub struct Worker {
    pub id: WorkerId,
    pub mode: Mode,
}

impl Worker {
    pub fn create(id: WorkerId) -> Worker {
        Worker { id, mode: Mode::Fast }
    }
}

impl Engine for Worker {
    fn execute(&self) -> u32 {
        MAX_RETRIES
    }
}
"#,
            ),
            (
                "src/app.rs",
                r#"use crate::service::{Engine, Mode, Worker, MAX_RETRIES};

pub mod helpers {
    pub fn helper_calc(v: u32) -> u32 {
        v + 1
    }
}

macro_rules! log_event {
    ($v:expr) => {
        $v
    };
}

pub fn run_app(w: Worker, _m: Mode) -> u32 {
    let created = Worker::create(1);
    let base = created.execute();
    let total = helpers::helper_calc(base);
    log_event!(total + MAX_RETRIES)
}

#[test]
fn test_worker_runs() {
    let w = Worker::create(7);
    let _ = run_app(w, Mode::Fast);
}
"#,
            ),
        ],
        expected_defs: vec![
            def("src/service.rs", "MAX_RETRIES", SymbolKind::Const),
            def("src/service.rs", "Engine", SymbolKind::Trait),
            def("src/service.rs", "execute", SymbolKind::Method),
            def("src/service.rs", "Mode", SymbolKind::Type),
            def("src/service.rs", "WorkerId", SymbolKind::Type),
            def("src/service.rs", "Worker", SymbolKind::Type),
            def("src/service.rs", "id", SymbolKind::Field),
            def("src/service.rs", "mode", SymbolKind::Field),
            def("src/service.rs", "create", SymbolKind::Method),
            def("src/app.rs", "helpers", SymbolKind::Module),
            def("src/app.rs", "helper_calc", SymbolKind::Function),
            def("src/app.rs", "log_event", SymbolKind::Macro),
            def("src/app.rs", "run_app", SymbolKind::Function),
            def("src/app.rs", "test_worker_runs", SymbolKind::Test),
        ],
        expected_edges: vec![
            edge("src/service.rs", "Engine", EdgeKind::Implementation),
            edge("src/service.rs", "WorkerId", EdgeKind::TypeUse),
            edge("src/app.rs", "Worker", EdgeKind::Import),
            edge("src/app.rs", "Worker", EdgeKind::TypeUse),
            edge("src/app.rs", "create", EdgeKind::Call),
            edge("src/app.rs", "helper_calc", EdgeKind::Call),
            edge("src/app.rs", "log_event", EdgeKind::Call),
            edge("src/app.rs", "run_app", EdgeKind::Call),
        ],
    }
}

fn python_fixture() -> LanguageFixture {
    LanguageFixture {
        language: "python",
        files: &[
            (
                "pkg/models.py",
                r#"DEFAULT_LIMIT = 10

class BaseTask:
    task_name = "base"

    def run(self):
        return DEFAULT_LIMIT
"#,
            ),
            (
                "pkg/runner.py",
                r#"from pkg.models import BaseTask, DEFAULT_LIMIT

class RunnerTask(BaseTask):
    retries = 2

    def build(self, task: BaseTask) -> int:
        return task.run()

def compute_score(task: BaseTask) -> int:
    runner = RunnerTask()
    return runner.build(task)

def test_runner_score():
    t = BaseTask()
    compute_score(t)
"#,
            ),
        ],
        expected_defs: vec![
            def("pkg/models.py", "DEFAULT_LIMIT", SymbolKind::Const),
            def("pkg/models.py", "BaseTask", SymbolKind::Type),
            def("pkg/models.py", "task_name", SymbolKind::Field),
            def("pkg/models.py", "run", SymbolKind::Method),
            def("pkg/runner.py", "RunnerTask", SymbolKind::Type),
            def("pkg/runner.py", "retries", SymbolKind::Field),
            def("pkg/runner.py", "build", SymbolKind::Method),
            def("pkg/runner.py", "compute_score", SymbolKind::Function),
            def("pkg/runner.py", "test_runner_score", SymbolKind::Test),
        ],
        expected_edges: vec![
            edge("pkg/runner.py", "BaseTask", EdgeKind::Import),
            edge("pkg/runner.py", "BaseTask", EdgeKind::Implementation),
            edge("pkg/runner.py", "BaseTask", EdgeKind::TypeUse),
            edge("pkg/runner.py", "compute_score", EdgeKind::Call),
        ],
    }
}

fn typescript_javascript_fixture() -> LanguageFixture {
    LanguageFixture {
        language: "typescript",
        files: &[
            (
                "web/types.ts",
                r#"export const DEFAULT_TTL = 60;

export type StoreId = string;

export enum Status {
    Active,
    Closed,
}

export interface Store {
    save(id: StoreId): Status;
}

export class MemoryStore implements Store {
    capacity: number = 16;

    save(id: StoreId): Status {
        return Status.Active;
    }
}
"#,
            ),
            (
                "web/app.ts",
                r#"import { Store, MemoryStore, StoreId } from "./types";

export function createStore(): MemoryStore {
    return new MemoryStore();
}

export function saveRecord(store: MemoryStore, id: StoreId): void {
    store.save(id);
}

function test_store_flow(): void {
    const s = createStore();
    saveRecord(s, "k1");
}
"#,
            ),
            (
                "web/legacy.js",
                r#"const LEGACY_VER = 1;

class LegacyClient {
    endpoint = "/api";

    send(payload) {
        return payload;
    }
}

class SubClient extends LegacyClient {
    dispatch(x) {
        return formatPayload(x);
    }
}

function formatPayload(x) {
    return x;
}

function test_legacy_send() {
    const c = new SubClient();
    return c.dispatch("hi");
}
"#,
            ),
        ],
        expected_defs: vec![
            def("web/types.ts", "DEFAULT_TTL", SymbolKind::Const),
            def("web/types.ts", "StoreId", SymbolKind::Type),
            def("web/types.ts", "Status", SymbolKind::Type),
            def("web/types.ts", "Store", SymbolKind::Trait),
            def("web/types.ts", "MemoryStore", SymbolKind::Type),
            def("web/types.ts", "capacity", SymbolKind::Field),
            def("web/types.ts", "save", SymbolKind::Method),
            def("web/app.ts", "createStore", SymbolKind::Function),
            def("web/app.ts", "saveRecord", SymbolKind::Function),
            def("web/app.ts", "test_store_flow", SymbolKind::Test),
            def("web/legacy.js", "LEGACY_VER", SymbolKind::Const),
            def("web/legacy.js", "LegacyClient", SymbolKind::Type),
            def("web/legacy.js", "endpoint", SymbolKind::Field),
            def("web/legacy.js", "send", SymbolKind::Method),
            def("web/legacy.js", "SubClient", SymbolKind::Type),
            def("web/legacy.js", "dispatch", SymbolKind::Method),
            def("web/legacy.js", "formatPayload", SymbolKind::Function),
            def("web/legacy.js", "test_legacy_send", SymbolKind::Test),
        ],
        expected_edges: vec![
            edge("web/types.ts", "Store", EdgeKind::Implementation),
            edge("web/types.ts", "StoreId", EdgeKind::TypeUse),
            edge("web/app.ts", "MemoryStore", EdgeKind::Import),
            edge("web/app.ts", "MemoryStore", EdgeKind::TypeUse),
            edge("web/app.ts", "createStore", EdgeKind::Call),
            edge("web/app.ts", "saveRecord", EdgeKind::Call),
            edge("web/legacy.js", "LegacyClient", EdgeKind::Implementation),
            edge("web/legacy.js", "formatPayload", EdgeKind::Call),
        ],
    }
}

fn go_fixture() -> LanguageFixture {
    LanguageFixture {
        language: "go",
        files: &[
            (
                "goapp/store.go",
                r#"package goapp

const MaxItems = 64

type Storer interface {
	Save(key string) int
}

type MemStore struct {
	items int
}

func (m *MemStore) Save(key string) int {
	m.items++
	return m.items
}
"#,
            ),
            (
                "goapp/service.go",
                r#"package goapp

import "fmt"

type TrackedStore struct {
	MemStore
	label string
}

func NewStore() *MemStore {
	return &MemStore{items: 0}
}

func RunStore(s *MemStore) int {
	_ = fmt.Sprint(s)
	return s.Save("a")
}

func TestStoreSave() {
	s := NewStore()
	RunStore(s)
}
"#,
            ),
        ],
        expected_defs: vec![
            def("goapp/store.go", "goapp", SymbolKind::Module),
            def("goapp/store.go", "MaxItems", SymbolKind::Const),
            def("goapp/store.go", "Storer", SymbolKind::Trait),
            def("goapp/store.go", "Save", SymbolKind::Method),
            def("goapp/store.go", "MemStore", SymbolKind::Type),
            def("goapp/store.go", "items", SymbolKind::Field),
            def("goapp/service.go", "TrackedStore", SymbolKind::Type),
            def("goapp/service.go", "label", SymbolKind::Field),
            def("goapp/service.go", "NewStore", SymbolKind::Function),
            def("goapp/service.go", "RunStore", SymbolKind::Function),
            def("goapp/service.go", "TestStoreSave", SymbolKind::Test),
        ],
        expected_edges: vec![
            edge("goapp/service.go", "MemStore", EdgeKind::Implementation),
            edge("goapp/service.go", "MemStore", EdgeKind::TypeUse),
            edge("goapp/service.go", "NewStore", EdgeKind::Call),
            edge("goapp/service.go", "RunStore", EdgeKind::Call),
        ],
    }
}
