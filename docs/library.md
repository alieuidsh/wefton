# Knowledge library search

Try `wefton library find "release approval rules" --limit 2`. Choose three to
six specific words. Include terms in the language of the documents, even
when you ask in another language. For an Office file or PDF, mention the
format and the table, sheet, slide or page you need. Use the path, heading
and line range to check the excerpt. For example, a slide can include the
speaker's notes. PDF page numbers start at one. If no passage answers, search the files directly.

`wefton library` keeps a keyword index (SQLite FTS5, or Tantivy above the
chunk threshold) and, when a local embedding model is present, a vector
index. `library find` fuses the two scores. File names and title lines are
indexed with the body text: each chunk also carries its file-name tokens
and the document title (the first heading of its file, carried by every
chunk of that file). File-name priority applies only to filename-like
queries: a single token with no spaces that contains a dot or a path
separator, or that equals a file's name without its extension. For such
a query an exact full-name match ranks first, then an exact stem match,
then the fused score, in keyword, vector and hybrid search alike. For
every other query the fused score alone orders the results; file-name
token overlap is only a tie-breaker after the score, then the newer
file wins. File-name candidates still enter the candidate pool even
when their body score is low or the query is only part of a file-name
token (for example `compet` for `COMPETITOR-...`). Every equal final
score goes to the file with the newer modification time.

## When search is keyword-only

If no vector scores are available, `library index`, `library status` and
`library find` each print one bilingual line (`notice`, English then
Traditional Chinese) stating that search is keyword-only, why, and how to
enable embeddings. For a miss, `find` shortens the notice to the next
step and the ranking mode. When only some searched libraries have no usable
vector scores, the `find` notice names only those libraries instead of
claiming the whole search is keyword-only; the global line appears only
when every searched library is keyword-only. The plain legacy `find`
shape (`{query, results}`) also
carries that `notice`; add `--structured` for the full result. `--limit`
and `--k` are identical aliases: both cap the hits and both keep the
default legacy shape unless `--structured` (or `--scope`, `--mode` or
`--byte-budget`) is given.

Keyword search uses words and file locations. It can match a format such
as "spreadsheet" or "試算表" across languages, but it cannot translate
the contents of a document.

## Search by meaning (EmbeddingGemma 2)

A person or the current lead must supply `--actor` to enable search by meaning after setup. The next index downloads the model. Without it, ranking matches words. Search by meaning also finds notes written
in another language or with other words. It is off until you switch it on,
in `wefton setup` (the question `searchByMeaning`, also a key of the answers
file) or later:

```
wefton settings set search.meaning on --actor human:<name>
wefton library index <id>
```

Use `wefton library index <id> --retry-failed` to retry failed picture and sound embeddings.

Before the setup question, wefton looks at the machine (system, processor
features, memory, disk, cores) without downloading anything. A machine that
cannot run the model is not asked, with one line saying why; a weak one is
asked with "this computer may become slow" and no recommended. After the
download one short timed trial runs; too slow means words, and
`wefton settings set search.meaning on --actor human:<name>` tries again.

The first command that needs a part downloads it, says first what, how big and
from where, and checks the size and SHA-256 compiled into the program. An
interrupted download continues the next time. Without a network, words are
searched and the answer says so. Nothing is ever downloaded from inside a
sandbox or for a sandboxed agent's request. Linux on x86_64 only. A search
answers by words at once and never waits for the model.

| Part | Size | From | Licence | When |
|---|---|---|---|---|
| ONNX Runtime 1.32.0 | 14 MB | github.com/microsoft/onnxruntime | MIT | first need |
| Text model and tokenizer | 347 MB | huggingface.co/onnx-community/embeddinggemma-2-ONNX | Apache-2.0 | first need |
| Picture model | 196 MB | the same | Apache-2.0 | a library holds pictures or video |
| Sound model | 341 MB | the same | Apache-2.0 | a library holds sound files |

They stay in the data folder under `runtimes/` and `models/` after
`wefton uninstall`. `wefton doctor` reports
the status of search by meaning and scans, and says that NPU support is not
available in this version. Search by meaning runs on the CPU. wefton loads
only the files it can check: the pinned ones. A file changed or put there by
hand is moved to `<name>.damaged` and fetched again. `ORT_DYLIB_PATH` is not
read. Scanned PDF pages are not read unless you provide a PDFium library (see Model turns below); the rest of the file is.

**Memory.** A search needs about 0.5 GB of free memory, and indexing pictures
or sounds about 1.5 GB at its peak. A computer with 8 GB has room for this
beside the system and a few agents. When memory runs short the index pauses
instead of pushing on: what was finished stays, and running
`wefton library index <id>` again continues with the rest.

**Reading the answers.** The default mode is hybrid. It gives words and
meaning equal weight when both are available. This keeps precise names
searchable and lets paraphrases match. A fresh installation uses words
alone until you enable the local model and index with it. Use
`--mode keyword` for words alone or `--mode vector` for meaning alone.

The excerpt favors nearby matches within a section. Repeated PDF pages
with identical text share a result. Search skips PDF text layers flagged
as hidden until a page reading replaces them. When there is too little evidence,
the search returns an empty list and a one-line notice. Search the files
directly in that case. A useful passage can still be missed. `score` is
relative to the current results and `similarity` is a cosine. Read the
excerpt before relying on it, especially for short queries or mixed media.

**Word matching.** The keyword query drops common question words, tries
common English word endings and matches overlapping pairs of Chinese,
Japanese and Korean characters. These changes work with an existing index.

## The red list holds for the library too

One function decides whether a file's text may leave the disk, and
every door asks it at the moment text would leave: `library index`,
`library find` and the wiki, code search, find, relations, outline and
overlays, context packs and briefs, `mod use`, and the review diff and
review copy. The decision judges the file, its folder, the library
root itself and everything above the root, on both the path as written
and the path as resolved, so a listed folder used as a root, a root
below it, and a linked root are all refused. Only an active work
folder below the data folder's `worktrees` or `review-copies` is
exempt from what stands above it.

`library index` and `library find` enforce the person's
`red-list.txt` exactly as the code index and the sandbox do, `!`
exceptions and the built-in `.env.example` / `.env.template`
exceptions included. A file the list names, a file with a secret name
(`*.pem`, `*.key`, private SSH key names such as `id_rsa` without
`.pub`, `.env*`, `*.pfx`, `*credentials*`, `*.kdbx`), and a link are
never indexed and never returned. A library that already holds such a
file loses its rows at the next index run, and after that run its
words are in no file of the library folder. `find` withholds its hits
at once when the list changes, before any reindex.

Both `library index` and `library status` count every left-out file
by reason (`skip_counts`: `red_listed`, `secret_name`, `symlink`,
`other`, `total_skipped`). Names of broken or unreadable files are
shown at once; names of protected files appear only with
`--show-skipped`. An unreadable list fails indexing and finding
closed, never open; `wefton doctor` names the broken line. In a review
diff a protected file keeps its name and its lines become one
sentence that says this part was not reviewed, and the verdict and
the leader hear of it.

## Model turns

`library index` asks a model to read scanned pages and difficult tables when a PDFium library is present (not shipped in this release; without it, scanned PDF pages are not read and indexing proceeds with the rest of the file). It first
says how many pages need a model. The default limit is 20 model turns per run (a project
can set `limits.library.model_turns_per_run`; a machine-wide fallback lives in
`config/find.json` as `/tier2/model_turns_per_run`, 0-1000, and the project's own
setting wins). These turns obey account pauses and
the project's turn budget, and the run stops at the first quota or rate-limit
answer; unread pages wait. `--max-model-turns <count>` lowers the limit of one
run and never raises it, whoever runs it. To send more, raise the project's limit
with `wefton project limits set library.model_turns_per_run=<count> --project
<id> --actor <actor>` and index again; a library without a project uses the machine-wide value in
`config/find.json`. A run that stops at its limit, or was asked for more, says how.
