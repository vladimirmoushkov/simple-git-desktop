# temporary time marks in discard.rs; taken out with git checkout
p='crates/sgd_core/src/native_write/discard.rs'
s=open(p, encoding='utf-8').read()
def before(anchor, name, start=0):
    global s
    i=s.index(anchor, start)
    j=s.rfind('\n', 0, i)+1
    s=s[:j]+'    mark("%s");\n'%name+s[j:]
    return i
d=s.index('\nfn discard(\n')
u=s.index('\nfn undo(\n')
for anchor,name in [
 ('let request = MoveRequest','start'),]:
    pass
def seq(start, pairs):
    global s
    at=start
    for anchor,name in pairs:
        i=s.index(anchor, at)
        j=s.rfind('\n',0,i)+1
        ins='    mark("%s");\n'%name
        s=s[:j]+ins+s[j:]
        at=i+len(ins)+len(anchor)
seq(u,[
 ('let repo = open(git','u:begin'),
 ('let begun = SystemTime::now();','u:open+lock+index'),
 ('let settings = Settings::read','u:look'),
 ('if !others.is_empty() {','u:is-as-left'),
 ('let reading = crate::lfs','u:in-the-way'),
 ('let others = changed_since','u:stage-working'),
 ('let token = prove_move_across','u:look-again'),
 ('cancel.check()?;','u:prove'),
 ('let mut notices = applied','u:move-files'),
 ('txn.mark_fresh(','u:give-back'),
 ('worktree_writer::forget_record','u:index-save'),
 ('match git.stashes(location) {','u:hooks'),
 ('    Ok(notices)\n}','u:drop-copy'),
])
d=s.index('\nfn discard(\n')
seq(d,[
 ('let repo = open(git','d:begin'),
 ('let mut txn = IndexTxn','d:open+hooks'),
 ('let originals','d:lock+index+checks'),
 ('step("discard:read")','d:flush-batch'),
 ('let mut deletes','d:stage-working'),
 ('let mut moves','d:look+raw'),
 ('let request = MoveRequest','d:is-written'),
 ('let copy = match keep','d:prove'),
 ('batch.finish()?;','d:copy-commits'),
 ('step("discard:proved")','d:flush'),
 ('let applied = match txn.move_files','d:stash-ref'),
 ('txn.mark_fresh(applied','d:move-files'),
 ('let saved = failpoint','d:done-check'),
 ('worktree_writer::forget_record','d:index-save'),
 ('    Ok(discarded)\n}','d:rest+hook'),
])
old='''        self.in_write_lock(location, WriteKind::UndoDiscard, cancel, None, || {
            undo(self, location, discarded, progress, cancel)
        })
'''
assert s.count(old)==1
s=s.replace(old,'''        mark("u:enter");
        let out = self.in_write_lock(location, WriteKind::UndoDiscard, cancel, None, || {
            undo(self, location, discarded, progress, cancel)
        });
        mark("u:return");
        out
''')
s+='''
fn mark(name: &str) {
    use std::sync::Mutex;
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap();
    let now = std::time::Instant::now();
    if std::env::var_os("SGD_MARKS").is_some() {
        let took = last.map_or(0.0, |then| now.duration_since(then).as_secs_f64() * 1000.0);
        eprintln!("MARK {name} {took:.2}");
    }
    if name == "u:look-again" {
        crate::native_write::marks::start();
    }
    if name == "u:prove" {
        eprintln!("PROOF {}", crate::native_write::marks::take());
    }
    *last = Some(now);
}
'''
open(p,'w', encoding='utf-8').write(s)

# the sizes that are asked about, and a switch: the files compared by the calling thread alone, as with few of them
p='crates/sgd_core/tests/discard_speed.rs'
s=open(p, encoding='utf-8').read()
old='sizes(&[(1_000, 1), (1_000, 1_000), (10_000, 1_000)])'
assert s.count(old)==1
open(p,'w', encoding='utf-8').write(s.replace(old,'[(1_000, 32), (1_000, 100), (1_000, 300), (1_000, 1_000)]'))
p='crates/sgd_core/src/native_write/discard.rs'
s=open(p, encoding='utf-8').read()
old='if undo.len() < MANY_COMPARES {'
assert s.count(old)==1
open(p,'w', encoding='utf-8').write(s.replace(old,'if undo.len() < MANY_COMPARES || std::env::var_os("SGD_ALONE").is_some() {'))
