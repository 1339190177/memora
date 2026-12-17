function organizeProgress(p) {
  return !p.total
  ? '正在读取本机记录…'
  : p.done === p.total - 1
    ? '正在核对出处…'
    : p.done === p.total - 2
      ? '正在合并相似做法…'
      : `本机提炼中 · ${p.done} / ${p.total - 2} 批`;
}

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

let localModel, lastScan;

function startProject(current) {
  const imported = current.records > 0;
  const title = imported ? `已导入 ${fmt(current.records)} 条记录` :
    lastScan === 0 ? '未找到可导入的记录' : esc(projectLabel(current));
  const description = imported
    ? localModel ? '整理会合并重复经验，单独列出冲突。只有你采纳的内容才会进入 Agent 上下文。'
      : '打开资料库，选择一条记录，点击「提炼」即可创建待审摘要。'
    : lastScan === 0 ? '检查项目目录中是否有 AGENTS.md、CLAUDE.md，或选择有本机会话的项目。'
    : localModel ? '导入项目规则和本机会话。请确认下方服务在本机离线运行，再将记录交给它整理。'
    : '导入项目规则和本机会话，在资料库中查看和提炼原文。';
  return `<section class="startCard">
    <span class="badge">${icon(imported ? 'book' : 'folder')}${imported ? '项目记忆' : '本地项目'}</span>
    <h1>${title}</h1><small class="startPath">${esc(current.path)}</small>
    <p>${description}</p>
    <div class="startActions">
      ${localModel && current.available && lastScan !== 0 ? imported
        ? '<button class="primary" id="firstRun">开始整理</button>'
        : '<button class="primary" id="combined">导入并整理</button>' : ''}
      ${imported ? '<button id="browseImported" class="secondary">查看资料库</button>'
        : `<button class="${localModel && lastScan !== 0 ? 'secondary' : 'primary'}" id="import">${lastScan === 0 ? '重新导入' : localModel ? '仅导入' : '导入项目记录'}</button>`}
      ${!imported ? '<button id="changeProject">切换项目</button>' : ''}
    </div>
    <div id="startProgress" role="status"></div>
    <div class="modelReady">${icon('lock')}<span>${localModel ? '127.0.0.1:18884 · ' + esc(localModel) : '本机整理模型未连接'}</span><button id="probeModel">${icon('refresh')}重新检测</button></div>
    <button id="manageModels">管理本地模型</button>
  </section>`;
}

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
  if (!run) localModel = (await api('model_status')).model;
  const current = projects.find((p) => p.id === projectId);
  $('embed').hidden = !run && !current.records;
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
  const action = shelf === 'today'
    ? `<button data-reject="${m.id}">忽略</button><button data-edit="${m.id}">修改后采纳</button><button class="quickApprove" data-approve="${m.id}">${icon('check')}采纳</button>`
    : pair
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
  $('pages').innerHTML = list.length
    ? list
        .map((row) =>
          shelf === 'conflict'
            ? `<section class="contrast"><h2>${esc(row[0].reason)}</h2><div>${row.map((n) => noteRow(n, true)).join('')}</div></section>`
            : noteRow(row),
        )
        .join('')
    : !run
      ? current.available ? startProject(current)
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
    if (b.id === 'manageModels') return openSettings();
    if (b.id === 'changeProject') return goToProject(0);
    if (b.id === 'browseImported') return $('reviewTab').click();
    if (b.id === 'probeModel') {
      b.disabled = true;
      await readBrief();
      return await progress('progress');
    }
    if (b.id === 'combined') return await progress('scan_and_organize');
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
    if (b.dataset.approve) {
      await api('adopt', { ids: [+b.dataset.approve] });
      toast('已采纳，可在上下文中模拟召回');
      return await readBrief();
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
  if (!p.running && p.scanned != null && !polling && op === 'progress') {
    const current = projects.find((project) => project.id === projectId);
    if (!current.records && !notebook.run && !p.error && lastScan !== 0) {
      lastScan = 0;
      paintBook();
    }
  }
  const status = $('startProgress') || $('progress');
  $('progress').textContent = '';
  status.textContent =
    p.error ||
    (p.running
      ? p.translating ? `英文摘要索引 · ${p.done} / ${p.total}` : p.embedding ? `正在索引 · ${p.done} / ${p.total}` : p.scanning
        ? '正在导入本机记录…'
        : organizeProgress(p)
      : '');
  for (const b of [$('combined'), $('probeModel'), $('embed'),$('organize'), $('firstRun'), $('rescan'), $('import')]) if (b) b.disabled = p.running;
  if (p.running) progressTimer = setTimeout(() => progress('progress', true).catch(showError), 750);
  else if (polling || op !== 'progress') {
    if(p.embedding&&!p.error)toast(p.translating?'双语索引已更新':p.total?'向量索引已更新':'已是最新索引或暂无可索引记忆');
    if(p.unchanged)toast('原始资料没有变化，已沿用上次的整理与审核结果');
    if (p.scanning || p.scanned != null) {
      projects = (await api('projects')).projects;
      const n = projects.find((p) => p.id === projectId).records;
      lastScan = p.error && p.scanning ? undefined : n;
      if (notebook.run && !p.error && p.scanning) toast('项目记录已更新，共 ' + fmt(n) + ' 条');
    }
    await readBrief();
    if (p.error) ($('startProgress') || $('progress')).textContent = p.error;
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
  ${groups.pending.length ? `<section class="shortlist">
    <div class="line"><b>优先审核</b><button data-shelf="pending">全部 ${groups.pending.length} 条 ${icon('right')}</button></div>
    ${groups.pending.slice(0, 3).map(n => noteRow(n)).join('')}
  </section>` : !groups.conflict.length && !groups.active.length
    ? '<p class="meta">本轮没有待审建议，可以在资料库查看原文并手动提炼。</p>' : ''}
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
