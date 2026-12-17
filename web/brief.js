let notebook,
  shelf = 'today',
  progressTimer;
const marked = new Set();
const shelves = {
  today: ['sun', '今日'],
  pending: ['star', '整理建议'],
  conflict: ['filter', '需要确认'],
  active: ['book', '知识库'],
  timeline: ['clock', '时间线'],
  archive: ['inbox', '已归档'],
};

async function showBrief() {
  for (const tab of ['review', 'lab', 'brief'])
    $(tab + 'Tab').setAttribute('aria-pressed', tab === 'brief');
  $('brief').hidden = false;
  $('inbox').hidden = $('lab').hidden = true;
  document.title = 'Memora · 项目记忆';
  if (window.memoraDesktop) window.ipc.postMessage('brief');
  try {
    await readBrief();
    await progress('progress');
  } catch (e) {
    showError(e);
  }
}
$('briefTab').onclick = showBrief;

async function readBrief() {
  notebook = await api('brief');
  notebook.events = (await api('timeline')).events;
  const { run } = notebook;
  const current = projects.find((p) => p.id === projectId);
  $('rescan').hidden = !current.available || (!run && !current.records);
  $('project').textContent = $('bookName').textContent = projectLabel(current);
  $('stats').innerHTML = run
    ? `<details><summary>${icon('lock')}本机整理 · ${time(run.at, true)} ${icon('right')}</summary>
  <div>${esc(run.model)}<br>扫描 ${fmt(run.report.scanned)} 条，过滤 ${fmt(run.report.skipped)} 条，去重 ${fmt(run.report.duplicates)} 条。<br>模型阅读 ${fmt(run.report.excerpts)} 段节选，生成 ${run.report.claims} 条候选，最终引用 ${run.report.sources} 条原文。<br>沿用 ${run.report.retained} 组，截取长文 ${run.report.clipped} 条，依据不足 ${run.report.unsupported} 组。</div></details>`
    : '';

  const groups = groupNotes();
  if (shelf === 'pending' && !groups.pending.length)
    shelf = groups.conflict.length ? 'conflict' : groups.active.length ? 'active' : shelf;
  if (shelf === 'conflict' && !groups.conflict.length) shelf = groups.pending.length ? 'pending' : 'active';
  for (const id of marked) if (!groups.pending.some((n) => n.memory.id === id)) marked.delete(id);
  paintBook();
}

function groupNotes() {
  const groups = {
    today: [],
    timeline: notebook.events,
    pending: [],
    conflict: [],
    active: [],
    archive: [],
  };
  for (const n of notebook.notes) {
    if (n.memory.state === 'pending' && n.peer) {
      const other = notebook.notes.find((b) => b.memory.id === n.peer);
      if (other?.memory.state !== 'pending' || n.memory.id < n.peer)
        groups.conflict.push([n, other].filter(Boolean));
    } else (groups[n.memory.state] || groups.archive).push(n);
  }
  return groups;
}
function noteRow(n, pair = false) {
  const { memory: m, title, sources } = n;
  const check = shelf === 'pending';
  const action = pair
    ? m.state === 'pending'
      ? `<button class="primary" data-choose="${m.id}">${m.replaces ? '替换现行规则' : '采纳这一条'}</button>${m.replaces ? '<button data-reject="' + m.id + '">保留原规则</button>' : ''}`
      : badge(m.state)
    : check
      ? `<button data-edit="${m.id}">修改后采纳</button><button data-reject="${m.id}">忽略</button>`
      : m.state === 'active'
        ? `<button data-pin="${m.id}" aria-pressed="${n.pinned}">${n.pinned ? '已收藏' : '收藏'}</button>${[1, -1].map((value) => `<button data-feedback="${value}" data-mid="${m.id}" aria-pressed="${n.feedback === value}">${value === 1 ? '有用' : '少推荐'}</button>`).join('')}<button data-revoke="${m.id}">撤回</button>`
        : badge(m.state) +
          (['rejected', 'revoked'].includes(m.state)
            ? `<button data-reopen="${m.id}">重新考虑</button>`
            : '');
  return `<article class="note" data-note="${m.id}">
 <div class="noteLine">
 ${check ? `<input type="checkbox" id="pick${m.id}" value="${m.id}" ${marked.has(m.id) ? 'checked' : ''}>` : ''}
 <div class="writing">
 <label ${check ? `for="pick${m.id}"` : ''}><strong>${esc(title)}</strong><span>${esc(m.content)}</span></label>
 <div class="noteTools"><button data-cite="${m.id}" aria-expanded="false">${icon('right')}${sources.length} 条出处</button>
 <button class="askNote" data-ask="${m.id}">${icon('star')}追问</button> ${action}</div>
 <div class="quotes" hidden></div>
 </div></div></article>`;
}
function paintBook() {
  const groups = groupNotes(),
    list = groups[shelf],
    run = notebook.run,
    current = projects.find((p) => p.id === projectId);
  $('shelves').innerHTML = Object.entries(shelves)
    .map(([key, [symbol, title]]) =>
      key === 'conflict' && !groups[key].length
        ? ''
        : `<button aria-pressed="${key === shelf}" data-shelf="${key}">${icon(symbol)}${title}<span>${['today', 'timeline'].includes(key) ? '' : groups[key].length}</span></button>`,
    )
    .join('');
  $('shelves').hidden = !run;
  $('bookHeading').hidden = !run;
  $('organize').hidden = !run || !current.available;
  if (run && (shelf === 'timeline' || shelf === 'today')) return overview(groups, run);
  const caption = {
    pending: '勾选值得保留的做法。采纳后，项目里的 Agent 才能检索到这些摘要。',
    conflict: '同一件事出现了不同做法。采纳一条会归档另一条，也可以暂时保留分歧。',
    active: '这些摘要已可用于当前项目。可以在上下文中预览检索结果。',
    archive: '已忽略、已撤回或来源失效的摘要不会进入上下文。',
  };
  $('bookHeading').innerHTML =
    `<h1>${shelves[shelf][1]} <span>${list.length}</span></h1><p>${caption[shelf]}</p>`;
  $('shelves').hidden = !run;
  $('bookHeading').hidden = !run;
  $('pages').innerHTML = list.length
    ? list
        .map((row) =>
          shelf === 'conflict'
            ? `<section class="contrast"><h2>${esc(row[0].reason)}</h2><div>${row.map((n) => noteRow(n, true)).join('')}</div></section>`
            : noteRow(row),
        )
        .join('')
    : !run
      ? current.records
        ? `${empty('star', '整理一份项目记忆', '已导入 ' + fmt(current.records) + ' 条记录。使用本机模型提炼建议，原文仍可在资料库查看。')}<button class="primary" id="firstRun">开始整理</button>`
        : current.available
          ? `${empty('folder', '导入 ' + esc(projectLabel(current)) + ' 的项目记录', '读取项目规则和可归属到此目录的本机 Agent 会话。可在导入后选择是否运行本机模型。')}<button class="primary" id="import">导入项目记录</button>`
          : empty('folder', '项目文件夹不可用', '已导入的记录仍可在资料库查看。')
      : empty(
          'check',
          {
            pending: '没有待采纳的建议',
            active: '还没有采纳的建议',
            archive: '归档为空',
            conflict: '没有待确认的分歧',
          }[shelf],
          '',
        );
  if (shelf === 'conflict')
    for (const b of $('pages').querySelectorAll('[data-cite]'))
      citations(b, +b.dataset.cite).catch(showError);
  $('organize').hidden = !run || !current.available;
  $('decisions').hidden = shelf !== 'pending' || !list.length;
  if (!$('decisions').hidden) {
    $('decisions').innerHTML =
      `<label class="push"><input type="checkbox" id="pickAll"> 全选建议</label><button id="adopt" class="primary"></button>`;
    updateSelection();
  }
}
function updateSelection() {
  const total = groupNotes().pending.length;
  $('pickAll').checked = marked.size === total;
  $('pickAll').indeterminate = marked.size > 0 && marked.size < total;
  $('adopt').disabled = !marked.size;
  $('adopt').innerHTML = icon('check') + '采纳所选' + (marked.size ? ' · ' + marked.size : '');
}
$('pages').onchange = (e) => {
  if (e.target.type !== 'checkbox') return;
  if (e.target.checked) marked.add(+e.target.value);
  else marked.delete(+e.target.value);
  updateSelection();
};
$('decisions').onchange = (e) => {
  for (const input of $('pages').querySelectorAll('input')) {
    input.checked = e.target.checked;
    if (input.checked) marked.add(+input.value);
    else marked.delete(+input.value);
  }
  updateSelection();
};
async function citations(button, id) {
  const box = button.closest('.writing').querySelector('.quotes');
  box.hidden = !box.hidden;
  button.setAttribute('aria-expanded', !box.hidden);
  if (box.hidden || box.childElementCount) return;
  const note = notebook.notes.find((n) => n.memory.id === id);
  box.textContent = '读取本机记录…';
  const rows = await Promise.all(note.sources.map((id) => api('detail', { id })));
  box.innerHTML = rows
    .map(({ memory, evidence }) => {
      const e = evidence.find((r) => r.live) || evidence[0];
      const text = memory.content.match(/<user_query>([\s\S]*?)<\/user_query>/)?.[1] || memory.content;
      return `<blockquote><b>${actor(e.agent)} · ${esc(roles[e.role] || e.role)} ${e.event_time ? time(e.event_time) : ''} · ${e.role === 'document' ? esc(e.path.split('/').pop()) : '#' + memory.id}</b><div>${esc(text.trim())}</div></blockquote>`;
    })
    .join('');
}
function editNote(id) {
  const n = notebook.notes.find((n) => n.memory.id === id);
  const dialog = $('dialog');
  dialog.innerHTML = `<h2>${esc(n.title)}</h2><p>保留 ${n.sources.length} 条原始出处。采纳后，项目里的 Agent 可以检索到修改后的正文。</p>
 <textarea id="revision" aria-label="修改建议" rows="6">${esc(n.memory.content)}</textarea>
 <div class="error" role="alert"></div><div class="buttons"><button id="cancel">取消</button><button id="saveRevision" class="primary">采纳修改</button></div>`;
  $('cancel').onclick = () => dialog.close();
  $('saveRevision').onclick = async () => {
    const content = $('revision').value.trim();
    if (!content) {
      $('revision').focus();
      return;
    }
    $('saveRevision').disabled = true;
    try {
      await api('revise', { id, content });
      dialog.close();
      toast('已采纳修改，原始出处已保留');
      await readBrief();
    } catch (err) {
      dialog.querySelector('.error').textContent = err.message;
      $('saveRevision').disabled = false;
    }
  };
  dialog.showModal();
  $('revision').focus();
}
$('brief').onclick = async (e) => {
  const b = e.target.closest('button');
  if (!b) return;
  const { shelf: next, cite, choose, reject, revoke, edit, reopen } = b.dataset;
  try {
    if (b.dataset.jump) return inspectMemory(+b.dataset.jump).catch(showError);
    if (b.dataset.pin || b.dataset.feedback) {
      const on = b.getAttribute('aria-pressed') === 'true';
      if (b.dataset.pin) await api('pin', { id: +b.dataset.pin, pinned: !on });
      else await api('feedback', { id: +b.dataset.mid, value: on ? 0 : +b.dataset.feedback });
      await readBrief();
      return;
    }
    if (next) {
      shelf = next;
      paintBook();
      $('pages').scrollTop = 0;
      return;
    }
    if(b.id==='embed')return await progress('embed');
    if (edit) return editNote(+edit);
    if (cite) return await citations(b, +cite);
    if (['import', 'rescan'].includes(b.id)) return await progress('scan');
    if (['firstRun', 'organize'].includes(b.id)) return await progress('consolidate');
    if (b.dataset.ask) return;
    b.disabled = true;
    if (reopen) {
      await api('review', { id: +reopen, action: 'reopen' });
      shelf = notebook.notes.find((n) => n.memory.id === +reopen).peer ? 'conflict' : 'pending';
      await readBrief();
      toast('已移回待确认的建议');
      return;
    }
    if (b.id === 'adopt') await api('adopt', { ids: [...marked] });
    else if (choose || reject || revoke)
      await api('review', {
        id: +(choose || reject || revoke),
        action: choose ? 'approve' : reject ? 'reject' : 'revoke',
      });
    else return;
    toast(
      revoke
        ? '已撤回，后续检索不再使用'
        : reject
          ? '已移到归档'
          : choose
            ? '已采纳，另一条已归档'
            : `已采纳 ${marked.size} 条项目记忆`,
    );
    await readBrief();
  } catch (e) {
    showError(e);
  } finally {
    b.disabled = false;
  }
};

async function progress(op, polling = false) {
  clearTimeout(progressTimer);
  const p = await api(op);
  $('progress').textContent =
    p.error ||
    (p.running
      ? p.translating ? `英文摘要索引 · ${p.done} / ${p.total}` : p.embedding ? `正在索引 · ${p.done} / ${p.total}` : p.scanning
        ? '正在导入本机记录…'
        : !p.total
          ? '正在读取本机记录…'
          : p.done === p.total - 1
            ? '正在核对出处…'
            : p.done === p.total - 2
              ? '正在合并相似做法…'
              : `本机提炼中 · ${p.done} / ${p.total - 2} 批`
      : '');
  for (const b of [$('embed'),$('organize'), $('firstRun'), $('rescan'), $('import')]) if (b) b.disabled = p.running;
  if (p.running) progressTimer = setTimeout(() => progress('progress', true).catch(showError), 750);
  else if (polling || op !== 'progress') {
    if(p.embedding&&!p.error)toast(p.translating?'双语索引已更新':p.total?'向量索引已更新':'已是最新索引或暂无可索引记忆');
    if(p.unchanged)toast('原始资料没有变化，已沿用上次的整理与审核结果');
    if (p.scanning) {
      projects = (await api('projects')).projects;
      const n = projects.find((p) => p.id === projectId).records;
      if (!p.error) toast(n ? '项目记录已更新，共 ' + fmt(n) + ' 条' : '未找到可导入的项目规则或会话');
    }
    await readBrief();
  }
}

function overview(groups, run) {
  $('decisions').hidden = true;
  const r = run.report;
  const today = shelf === 'today';
  const events = notebook.events;
  const labels = {
    proposed: '整理建议',
    pending: '重新考虑',
    active: '已采纳',
    rejected: '已忽略',
    revoked: '已撤回',
    superseded: '已替代',
  };
  const activity = events.filter((e) => new Date(e.at * 1000).toDateString() === new Date().toDateString());
  $('bookHeading').innerHTML = today
    ? `<h1>今日变化 <span>${time(Date.now(), true)}</span></h1><p>今天有 ${activity.length} 条变动 · 最近整理于 ${time(run.at)}</p>`
    : `<h1>决策时间线</h1><p>最近 ${events.length} 条变动 · 点击查看证据与版本关系</p>`;
  const highlights = [
    ['conflict', 'filter', '需要确认', groups.conflict.length],
    ['pending', 'star', '整理建议', groups.pending.length],
    ['active', 'book', '已采纳', groups.active.length],
  ];
  const recent = today ? events.slice(0, 6) : events;
  $('pages').innerHTML = `<div class="overview">${
    today
      ? `<div class="highlights">${highlights.map(([key, ic, label, num]) => `<button data-shelf="${key}" ${num ? '' : 'disabled'}><span>${icon(ic)}${label}</span><b>${num}</b></button>`).join('')}</div>
  ${groups.conflict.length ? `<button class="priority" data-shelf="conflict"><div><small>待你决定</small><strong>${esc(groups.conflict[0][0].reason)}</strong></div>${icon('right')}</button>` : ''}
  <div class="coverage"><div class="line"><b>上次整理</b><small>${fmt(r.sources)} 条原文被引用</small></div>
   <div class="meter"><i style="width:${(100 * r.excerpts) / Math.max(1, r.scanned)}%"></i><i style="width:${(100 * r.duplicates) / Math.max(1, r.scanned)}%"></i></div>
   <small>扫描 ${fmt(r.scanned)} · 阅读 ${fmt(r.excerpts)} · 去重 ${fmt(r.duplicates)} · 过滤 ${fmt(r.skipped)} · 沿用 ${r.retained} 组决定</small></div>
   <div class="line"><b>最近变化</b><button data-shelf="timeline">查看全部 ${icon('right')}</button></div>`
      : ''
  }
  ${recent.map((e) => `<button class="moment" data-jump="${e.id}"><small>${time(e.at, true)}</small><span class="badge ${esc(e.action)}">${labels[e.action] || esc(e.action)}</span><span>${esc(e.title || e.content)}</span><small>${e.replaces ? '#' + e.replaces + ' → ' : ''}#${e.id}</small></button>`).join('') || empty('clock', '还没有决策记录', '')}</div>`;
}
async function inspectMemory(id) {
  const d = await api('detail', { id });
  if (mode === 'Fullscreen') await changeDock('Escape');
  if (mode === 'Popup') await changeDock(wideDock.matches ? 'ShowSidePanel' : 'Minimize');
  switchPage(false);
  state = d.memory.state;
  await load(id);
  await openDetail(id, true);
}
