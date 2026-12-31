//! Hand-written multi-language source trees and answer keys (`extract_fixtures`):
//! Java, C, C++, and C# (paired with `extract_fixtures_data.rs`).

use wefton_code_index::structure::{EdgeKind, SymbolKind};

use crate::extract_fixtures_data::{LanguageFixture, def, edge};

pub fn java_fixture() -> LanguageFixture {
    LanguageFixture {
        language: "java",
        files: &[
            (
                "javaapp/Repo.java",
                r#"package javaapp;

public interface Repo {
    int fetch();
}

public enum RepoState {
    OPEN,
    CLOSED
}
"#,
            ),
            (
                "javaapp/MemRepo.java",
                r#"package javaapp;

import javaapp.Repo;

public class MemRepo implements Repo {
    public static final int LIMIT = 12;
    private int count;

    public MemRepo(int count) {
        this.count = count;
    }

    public int fetch() {
        return count;
    }

    public int runService(MemRepo other) {
        return other.fetch();
    }

    @Test
    public void testFetch() {
        MemRepo r = new MemRepo(1);
        runService(r);
    }
}
"#,
            ),
        ],
        expected_defs: vec![
            def("javaapp/Repo.java", "javaapp", SymbolKind::Module),
            def("javaapp/Repo.java", "Repo", SymbolKind::Trait),
            def("javaapp/Repo.java", "fetch", SymbolKind::Method),
            def("javaapp/Repo.java", "RepoState", SymbolKind::Type),
            def("javaapp/MemRepo.java", "MemRepo", SymbolKind::Type),
            def("javaapp/MemRepo.java", "LIMIT", SymbolKind::Const),
            def("javaapp/MemRepo.java", "count", SymbolKind::Field),
            def("javaapp/MemRepo.java", "runService", SymbolKind::Method),
            def("javaapp/MemRepo.java", "testFetch", SymbolKind::Test),
        ],
        expected_edges: vec![
            edge("javaapp/MemRepo.java", "Repo", EdgeKind::Import),
            edge("javaapp/MemRepo.java", "Repo", EdgeKind::Implementation),
            edge("javaapp/MemRepo.java", "MemRepo", EdgeKind::TypeUse),
            edge("javaapp/MemRepo.java", "runService", EdgeKind::Call),
        ],
    }
}

pub fn c_fixture() -> LanguageFixture {
    LanguageFixture {
        language: "c",
        files: &[
            (
                "capp/engine.h",
                r#"#define ENGINE_MAGIC 42

typedef int EngineId;

enum EngineCode {
    ENGINE_OK = 0,
    ENGINE_ERR = 1
};

struct EngineCtx {
    int flags;
};

int engine_init(struct EngineCtx *ctx);
"#,
            ),
            (
                "capp/engine.c",
                r#"#include "engine.h"

int engine_init(struct EngineCtx *ctx) {
    return ctx->flags;
}

int engine_run(EngineId id) {
    struct EngineCtx ctx;
    ctx.flags = id;
    return engine_init(&ctx);
}

int test_engine_run(void) {
    return engine_run(ENGINE_MAGIC);
}
"#,
            ),
        ],
        expected_defs: vec![
            def("capp/engine.h", "ENGINE_MAGIC", SymbolKind::Macro),
            def("capp/engine.h", "EngineId", SymbolKind::Type),
            def("capp/engine.h", "EngineCode", SymbolKind::Type),
            def("capp/engine.h", "ENGINE_OK", SymbolKind::Const),
            def("capp/engine.h", "EngineCtx", SymbolKind::Type),
            def("capp/engine.h", "flags", SymbolKind::Field),
            def("capp/engine.c", "engine_init", SymbolKind::Function),
            def("capp/engine.c", "engine_run", SymbolKind::Function),
            def("capp/engine.c", "test_engine_run", SymbolKind::Test),
        ],
        expected_edges: vec![
            edge("capp/engine.c", "EngineId", EdgeKind::TypeUse),
            edge("capp/engine.c", "EngineCtx", EdgeKind::TypeUse),
            edge("capp/engine.c", "engine_init", EdgeKind::Call),
            edge("capp/engine.c", "engine_run", EdgeKind::Call),
        ],
    }
}

pub fn cpp_fixture() -> LanguageFixture {
    LanguageFixture {
        language: "cpp",
        files: &[
            (
                "cppapp/base.hpp",
                r#"#define CPP_VERSION 1

namespace cppapp {
using JobId = int;

enum JobStatus {
    JOB_READY = 0
};

class BaseWorker {
public:
    int retries;
    int start() { return retries; }
};
}
"#,
            ),
            (
                "cppapp/worker.cpp",
                r#"#include "base.hpp"

namespace cppapp {
class FastWorker : public BaseWorker {
public:
    int execute(JobId id) {
        return start() + id;
    }
};

int launch_worker(FastWorker *w, JobId id) {
    return w->execute(id);
}

int test_fast_worker() {
    FastWorker w;
    return launch_worker(&w, 3);
}
}
"#,
            ),
        ],
        expected_defs: vec![
            def("cppapp/base.hpp", "CPP_VERSION", SymbolKind::Macro),
            def("cppapp/base.hpp", "cppapp", SymbolKind::Module),
            def("cppapp/base.hpp", "JobId", SymbolKind::Type),
            def("cppapp/base.hpp", "JOB_READY", SymbolKind::Const),
            def("cppapp/base.hpp", "BaseWorker", SymbolKind::Type),
            def("cppapp/base.hpp", "retries", SymbolKind::Field),
            def("cppapp/base.hpp", "start", SymbolKind::Method),
            def("cppapp/worker.cpp", "FastWorker", SymbolKind::Type),
            def("cppapp/worker.cpp", "execute", SymbolKind::Method),
            def("cppapp/worker.cpp", "launch_worker", SymbolKind::Function),
            def("cppapp/worker.cpp", "test_fast_worker", SymbolKind::Test),
        ],
        expected_edges: vec![
            edge("cppapp/worker.cpp", "BaseWorker", EdgeKind::Implementation),
            edge("cppapp/worker.cpp", "JobId", EdgeKind::TypeUse),
            edge("cppapp/worker.cpp", "FastWorker", EdgeKind::TypeUse),
            edge("cppapp/worker.cpp", "launch_worker", EdgeKind::Call),
        ],
    }
}

pub fn csharp_fixture() -> LanguageFixture {
    LanguageFixture {
        language: "csharp",
        files: &[
            (
                "csapp/Contracts.cs",
                r#"namespace CsApp
{
    public interface IWorker
    {
        int Execute();
    }

    public struct JobConfig
    {
        public int Budget;
    }

    public enum JobState
    {
        Pending,
        Done
    }
}
"#,
            ),
            (
                "csapp/WorkerService.cs",
                r#"using CsApp;

namespace CsApp
{
    public class JobWorker : IWorker
    {
        public const int MaxJobs = 8;
        public string Name { get; set; }

        public JobWorker(JobConfig cfg)
        {
            Name = "worker";
        }

        public int Execute()
        {
            return MaxJobs;
        }

        public int Dispatch(JobWorker worker)
        {
            return worker.Execute();
        }

        [Fact]
        public void ExecuteRuns()
        {
            var cfg = new JobConfig();
            var w = new JobWorker(cfg);
            Dispatch(w);
        }
    }
}
"#,
            ),
        ],
        expected_defs: vec![
            def("csapp/Contracts.cs", "CsApp", SymbolKind::Module),
            def("csapp/Contracts.cs", "IWorker", SymbolKind::Trait),
            def("csapp/Contracts.cs", "Execute", SymbolKind::Method),
            def("csapp/Contracts.cs", "JobConfig", SymbolKind::Type),
            def("csapp/Contracts.cs", "Budget", SymbolKind::Field),
            def("csapp/Contracts.cs", "JobState", SymbolKind::Type),
            def("csapp/WorkerService.cs", "JobWorker", SymbolKind::Type),
            def("csapp/WorkerService.cs", "MaxJobs", SymbolKind::Const),
            def("csapp/WorkerService.cs", "Name", SymbolKind::Field),
            def("csapp/WorkerService.cs", "Dispatch", SymbolKind::Method),
            def("csapp/WorkerService.cs", "ExecuteRuns", SymbolKind::Test),
        ],
        expected_edges: vec![
            edge("csapp/WorkerService.cs", "CsApp", EdgeKind::Import),
            edge(
                "csapp/WorkerService.cs",
                "IWorker",
                EdgeKind::Implementation,
            ),
            edge("csapp/WorkerService.cs", "JobConfig", EdgeKind::TypeUse),
            edge("csapp/WorkerService.cs", "Dispatch", EdgeKind::Call),
        ],
    }
}
