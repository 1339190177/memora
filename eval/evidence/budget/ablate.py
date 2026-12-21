"""Instrument a disposable 8904d9d worktree only. Build that worktree once."""
from pathlib import Path
import subprocess as sp

base = Path('crates/code/src/navigation/compact')
assert sp.check_output(['git','rev-parse','HEAD'],text=True).startswith('8904d9d')
assert not sp.check_output(['git','status','--porcelain'])


def edit(path, before, after):
    text = path.read_text()
    assert text.count(before)==1, before
    path.write_text(text.replace(before,after))


def gate(name):
    return f'std::env::var("OMIT").as_deref()==Ok("{name}")'


c = base/'candidates.rs'
edit(c, 'self.expand(index, allowed, &mut seeds)?;', 'if !('+gate('graph')+'){self.expand(index, allowed, &mut seeds)?;}')
edit(c, 'self.pairs(&seeds, &terms, tests);', 'if !('+gate('pairs')+'){self.pairs(&seeds, &terms, tests);}')
edit(c, 'self.granular(&seed, &terms, tests);', 'if '+gate('granularity')+'''{
    self.offer(&seed,seed.start,seed.end,seed.score)
} else {self.granular(&seed, &terms, tests);}''')
edit(base/'rank.rs','let mut order = vec![];', 'let static_rank='+gate('mmr')+'; let mut order=vec![];')
edit(base/'rank.rs','let paired =','if static_rank {return e.score;} let paired =')
edit(base.with_suffix('.rs'),'index.search(q, 32,', 'index.search(q, if '+gate('width')+'{8}else{32},')
