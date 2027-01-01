# git2, patched

This folder is the published crate **git2 0.22.0** with changes in the source files that the list below names (two of them are new), so that text from a server (or a file name in a checkout) that is not
UTF-8 cannot panic, so that the SSH agent can be asked for one key, so that several references can be written at once in a reftable repository, and so that a merge can use Git's histogram diff. git2 turns the bytes a server sends (reference names, push refusal reasons, the host name of a
certificate) into `&str` with `from_utf8(..).unwrap()` inside callbacks that libgit2 calls from its own threads (the
Windows thread pool for WinHTTP). A panic there aborts the process. The changes:

- `src/remote.rs`: `RemoteHead::name()` and `symref_target()` return `"\u{fffd}"` for a name that is not UTF-8 instead of
  panicking; `name_bytes()` and `symref_target_bytes()` (new) return the bytes.
- `src/remote_callbacks.rs`: the update-tips, certificate-check and push-update-reference callbacks read their text with
  `String::from_utf8_lossy` (replacement characters), so a push refusal reason is always passed on.
- `src/repo.rs`: the fetch-head iteration reads the reference name the same way.
- `src/util.rs`: `bytes2path` (Windows) returns `"\u{fffd}"` for a path that is not UTF-8 instead of panicking. The checkout
  callbacks (`CheckoutBuilder::progress` and `notify`) get their paths through it, and a panic in a callback ends the process.
  Defence only: with a tree that has such a file name, libgit2 stats the file first and refuses ("failed to stat ... No
  mapping for the Unicode character exists in the target multi-byte code page"), before any callback sees the name, so the
  tests cannot reach the panic; they check that the clone ends with an error that names the file
  (`native_nonutf8.rs`).
- `src/cred.rs`: `Cred::ssh_key_from_agent_matching(username, publickey)` (new) is the agent credential that offers only the
  agent's key whose public half is the base64 text `publickey`; it calls `git_credential_ssh_key_from_agent_matching`, which the
  patched libgit2-sys adds (`third_party/libgit2-sys/README.md`, section 5).
- `src/reftable.rs` (new) and its two lines in `src/lib.rs`: `Repository::reftable_apply` writes a batch of references with their
  log lines, and `reftable_read` and `reftable_read_log` read the store in a Git folder without opening a repository. They call
  the functions that the patched libgit2-sys adds (`third_party/libgit2-sys/README.md`, section 9). Names and texts are
  bytes, a NUL byte in one is an error, ids carry their format, and a batch says whether nothing, everything, or everything but
  the linked worktree's own store was written.
- `src/merge.rs`: `MergeOptions::histogram` and `MergeFileOptions::histogram` (new) ask for the histogram diff, which the
  patched libgit2-sys adds (`third_party/libgit2-sys/README.md`, section 16).
- `src/repo.rs`: `Repository::remote_exact` and `remote_anonymous_exact` (new) make a remote with an address that is final:
  `git_remote_create_with_opts` with `GIT_REMOTE_CREATE_SKIP_INSTEADOF`, so that no `url.<base>.insteadOf` rule is applied to
  it a second time. The three declarations they need are added to libgit2-sys's `lib.rs`; no C source changes for this.
- `src/repo.rs`: `Repository::set_empty_object_format` (new) gives a repository without any object or reference another object
  format, as libgit2's own clone does once it has connected; any other repository is refused. It calls libgit2's internal
  `git_repository__set_objectformat`, whose declaration is added to libgit2-sys's `lib.rs`; no C source changes for this.

- `src/remote.rs`: `Remote::connect_with` (new) connects with everything a transfer sets for its connection (redirects and
  headers, which `connect_auth` leaves out), so that what the other side lists can be read and a push made over one
  connection. It calls `git_remote_connect_ext`, whose declaration is added to libgit2-sys's `lib.rs`.

- `src/repo.rs`: `Repository::graph_reachable_from_any` (new) asks whether a commit is reachable from any of several, as
  Git asks for the tags of `push.followTags`; its declaration is added to libgit2-sys's `lib.rs`.

- `src/lib.rs`: `is_gitmodules_on_ntfs` (new) asks libgit2 whether NTFS may take a name for `.gitmodules`; it calls
  `git_path_is_gitfile`, whose declaration is added to libgit2-sys's `lib.rs` (`third_party/libgit2-sys/README.md`, section 42).

- `src/config.rs`: `ConfigEntry::origin_path_bytes` (new) gives the file an entry was read from
  (`git_config_entry.origin_path`), so that a refusal can name it. No C source changes for this.

- `src/odb.rs`: `Odb::set_promisor` (new) says whether the packs that are written come from the promisor remote of a partial
  clone; it calls `git_odb_set_promisor`, which the patched libgit2-sys adds (`third_party/libgit2-sys/README.md`, section 57).

- `src/remote.rs`: `Remote::ask_for_all` (new) makes the next downloads ask for every wanted object, also for those that are
  here; it calls `git_remote_set_ask_for_all`, which the patched libgit2-sys adds (`third_party/libgit2-sys/README.md`, section 60).
- `src/odb.rs`, `src/lib.rs`: `Odb::follow_packs` and `PackOutside` (new) note what new packs name and do not have; they call
  `git_pack_outside_new` and its companions, which the patched libgit2-sys adds (the same section 60).
- `src/index.rs` and `src/repo.rs`: `Index::tree_cache` and `Index::set_tree_cache` (new) read and replace what an index
  remembers of its trees, and `Repository::is_tree_entry_name` (new) says whether a tree may have an entry of a name; they call the functions that the patched libgit2-sys adds (`third_party/libgit2-sys/README.md`, section 59).
- `src/index.rs`: `Index::read_from` and `Index::set_path` (new) read an index from the bytes of its file and name that file; they
  call the functions the patched libgit2-sys adds (`third_party/libgit2-sys/README.md`, section 70).
- `src/index.rs`: `Index::write_into` (new) writes the index and gives back the bytes of its file; it calls the function that the
  patched libgit2-sys adds (`third_party/libgit2-sys/README.md`, section 119).
- `src/index.rs`: `Index::edit` (new) takes out and enters many entries in one pass; it calls the function that the patched
  libgit2-sys adds (`third_party/libgit2-sys/README.md`, section 156). `Index::add` and it fill libgit2's entry in one function.
- `src/index.rs`: `Index::views`, `IndexViews` and `IndexEntryView` (new) go over the entries of an index without a copy of
  each path; `IndexEntryView::to_entry_without_path` copies the rest of an entry. They use `git_index_iterator_new` and its
  companions, whose declarations are added to libgit2-sys's `lib.rs`; no C source changes for this.
- `src/repo.rs`: `Repository::read_index` (new) reads the index file once and makes it the repository's; no C source changes for this.
- `src/index.rs`: `Index::cmp_path_at` (new) compares the path of the entry at a position without a copy of the entry.
- `src/merge.rs`: `MergeOptions::default_driver` (new) sets the field of that name, so that libgit2 does not read `merge.default` itself;
  no C source changes for this.

- `src/odb.rs`: `Odb::read_header` and `Odb::reader` check the type of an object, and one that isn't known is an error. Test:
  `native_pack_checks.rs`.
- `src/diff.rs`: `DiffFile::mode()` gives one of Git's six modes for every mode, the one that Git reads it as. Test: the same file.

Everything else, the licences (`LICENSE-MIT`, `LICENSE-APACHE`) included, is as published. `.github`, `ci`, `.gitmodules`,
`.gitignore`, `FUNDING.json`, `triagebot.toml`, `.cargo_vcs_info.json` and `Cargo.lock` were left out. The workspace
`Cargo.toml` replaces the crates.io copy through `[patch.crates-io]`; `Cargo.lock` lists git2 without a registry source for
that reason. `diff -ru` of this folder against the published crate shows exactly the changes above:

```
diff -ru ~/.cargo/registry/src/<index>/git2-0.22.0 third_party/git2
```

Not changed: the other `unwrap`s of `from_utf8` in git2 (reference, tag and worktree names) read the person's own
repository, not a server's text. (`bytes2path` was in this list; a clone's checkout reads the file names of the server's
tree, so it is not any more.)

`src/error.rs`: `Error::is_match_limit`, for the error class the vendored libgit2 gives when a pattern match is given up
at its bound (every pattern match is bounded, as for includeIf).

`src/odb.rs`: `PackOutside::borrowed`, the same view of a pack that lies outside for an object database that libgit2 lends in a
callback (patch 84 of `third_party/libgit2-sys`); it doesn't free the database.

`src/remote.rs`: `Remote::take_cuts` (new) lets a clone take over where the history of a shallow remote begins; it calls
`git_remote_set_take_cuts` (patch 88 of `third_party/libgit2-sys`).

`src/repo.rs`: `Repository::merge_base_search` and `MergeBaseSearch` (new) make several searches for merge bases that read each
commit once; they call `git_merge_base_search_new`, `_many` and `_free` (patch 112 of `third_party/libgit2-sys`).

`src/odb.rs`: `Odb::freshen_content` (new) reads a content in pieces, says whether the database has it and makes that object
young; it calls `git_odb_freshen_content` (patch 118 of `third_party/libgit2-sys`). It offers the reader no more of libgit2's buffer
(1 MiB, new for each content) than the content can still need, and clears just that.

`src/odb.rs`: a write into an `OdbWriter` that fails gives libgit2's reason (such as a full disk) and no longer "Write error".

`src/lib.rs`: `openings` (new) says how many repositories and single configuration files the process has opened through this
crate; `src/repo.rs`, `src/submodule.rs` and `src/config.rs` count them. For the test that no operation opens more of them
(`crates/sgd_core/tests/native_openings.rs`).

`src/odb.rs`: `Odb::open_ext` (new) opens the object database of a folder without a repository around it
(`git_odb_open_ext`), so that a thread needs no configuration to read and write objects.

`src/diff.rs`: `DiffOptions::histogram` (new) asks for Git's histogram diff; it sets `GIT_DIFF_HISTOGRAM` (patch 138
of `third_party/libgit2-sys`).

`src/repo.rs`: `Repository::forget_index` (new) is the first half of `read_index`: the repository lets go of its index, and
reads the file again when somebody asks for it.

`src/repo.rs`: `Repository::open_source` (new) opens the repository that a fetch or clone reads from, `Repository::open_target`
(new) one that a push goes to. They call libgit2's internal `git_repository__open_source` and `git_repository__open_target`, which
the patched libgit2-sys adds (`third_party/libgit2-sys/README.md`, section 130). `AtWork` (new) is a Git folder that an operation has
just made, or that of a linked worktree of an open repository, for as long as it works in it: it is opened then without the question
whose it is (`git_repository__init_at_work` and the three functions beside it).

`src/odb.rs`: `Odb::read_unchecked` (new) reads an object without the look whether its content is that of its name, and puts
it into no cache, for reads that show something; it calls `git_odb__read_unchecked` (patch 98 of `third_party/libgit2-sys`
made it), whose declaration is added to libgit2-sys's `lib.rs` (section 139 there).

`src/diff.rs`: `DiffOptions::skip_buffer_ids` (new) asks a diff of buffers not to name them; it sets
`GIT_DIFF_SKIP_BUFFER_IDS` (patch 141 of `third_party/libgit2-sys`). The bit was `GIT_DIFF_UPDATE_INDEX`, which means
nothing for buffers and keeps its meaning for all other diffs (`update_index` is a field of its own).

- `src/remote_callbacks.rs`: `RemoteCallbacks::push_listed` (new) is called when the objects of a push are listed, before the first
  of them goes out (patch 150 of `third_party/libgit2-sys`).
- `src/push_objects.rs` (new) and its two lines in `src/lib.rs`: `PushObjects` is that list, with the id, the kind and the size of
  each object, and with the ids that the remote's references are at.
- `src/odb.rs` and `src/index.rs`: `Odb::write_told` (new) also says whether it has written the object, and `Index::add_written` (new)
  adds an entry without asking for its object (patch 159 of `third_party/libgit2-sys`). `Index::add` has the same body.
- `src/index.rs`: `Index::get_path` looks the name up as it is, without the rules for a name that is added. A name that no entry has is
  not found, whatever it is.
- `src/odb.rs`: `Odb::before_new_packs` (new) tells of each complete pack before its index gets its name (patch 164 of
  `third_party/libgit2-sys`), until the returned `NewPacks` is dropped. An `OdbPackwriter` that was made meanwhile must not outlive
  that value: it calls the same function at its commit.
