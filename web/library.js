let projects = [],
  view = 'highlights',
  pageOffset = 0,
  feedSeq = 0,
  searchTimer;
function goToProject(id, note) {
  if ($('dialog').open) return;
  if (!projectId)
    sessionStorage.setItem(
      'libraryView',
      JSON.stringify({ view, pageOffset, search: $('findAll').value, scroll: $('feed').scrollTop }),
    );
  sessionStorage.setItem('scope', String(id));
  if (note) sessionStorage.setItem('focusNote', JSON.stringify(note));
  // A fresh document clears all selections, draft edits, timers and lab trials.
  location.reload();
}
$('home').onclick = $('backHome').onclick = () => goToProject(0);

async function openFolder(path) {
  try {
    const result = await api('open_folder', { path });
    $('dialog').close();
    goToProject(result.id);
  } catch (e) {
    if ($('dialog').open) $('dialog').querySelector('.error').textContent = e.message;
    else showError(e);
  }
}
function pickFolder() {
  if ($('dialog').open) return;
  if (window.memoraDesktop) return window.ipc.postMessage('pick');
  const dialog = $('dialog');
  dialog.innerHTML = `<h2>打开文件夹</h2><p>输入运行 Memora 的电脑上的项目目录。打开后可选择导入该项目的本机记录。</p>
 <label class="search">${icon('folder')}<input id="folderPath" aria-label="项目文件夹" placeholder="~/Projects/my-app" spellcheck="false" autocomplete="off"></label>
 <div class="error" role="alert"></div><div class="buttons"><button id="cancel">取消</button><button class="primary" id="selectFolder">打开</button></div>`;
  $('cancel').onclick = () => dialog.close();
  $('selectFolder').onclick = () => openFolder($('folderPath').value.trim());
  $('folderPath').onkeydown = (e) => {
    if (e.key === 'Enter' && !e.isComposing) $('selectFolder').click();
  };
  dialog.showModal();
  $('folderPath').focus();
}
$('openFolder').onclick = pickFolder;
document.addEventListener('keydown', (e) => {
  if (window.memoraDesktop && e.metaKey && e.key.toLowerCase() === 'o') {
    e.preventDefault();
    pickFolder();
  }
});
async function refreshLibrary(known) {
  projects = known || (await api('projects')).projects;
  $('folderFilter').hidden = !window.memoraDesktop || !projects.length;
  $('projectCount').textContent = projects.length;
  $('folders').innerHTML = projects
    .map(
      (p) =>
        `<button data-project="${p.id}" title="${esc(p.path)}">${icon('folder')}<span><b>${esc(projectLabel(p))}</b><small>${p.available ? fmt(p.records) + ' 条记录' : '目录离线'}</small></span>${icon('right')}</button>`,
    )
    .join('');
  return browse();
}
$('folders').onclick = (e) => {
  const b = e.target.closest('[data-project]');
  if (!b) return;
  const project = projects.find((p) => p.id === +b.dataset.project);
  if (project.available) openFolder(project.path);
  else goToProject(project.id);
};
function projectLabel(project) {
  const parts = project.path.split('/').filter(Boolean);
  for (let depth = 1; depth <= parts.length; depth++) {
    const suffix = parts.slice(-depth).join('/');
    if (!projects.some((p) => p.id !== project.id && p.path.endsWith('/' + suffix))) return suffix;
  }
  return project.path;
}
async function browse() {
  const seq = ++feedSeq,
    search = $('findAll').value.trim();
  const { items, more } = await api('browse', { filter: view, search, offset: pageOffset });
  if (seq !== feedSeq) return;
  if (!items.length && pageOffset) {
    pageOffset = 0;
    return browse();
  }
  $('moreRows').hidden = !more && !pageOffset;
  $('prevRows').disabled = !pageOffset;
  $('nextRows').disabled = !more;
  $('rowCount').textContent = `${pageOffset + 1} – ${pageOffset + items.length}`;
  $('feed').scrollTop = 0;
  if (!items.length) {
    const noProjects = !projects.length;
    $('feed').innerHTML = noProjects
      ? empty('folder', '打开你的第一个项目', '打开文件夹后，再选择导入该项目的规则和 Agent 会话。') +
        `<button class="primary" id="chooseFirst">打开文件夹</button>`
      : search
        ? empty('search', '没有匹配的记忆', '试试其他关键词或切换到全部记录。')
        : view === 'personal'
          ? empty('star', '还没有收藏', '在项目知识库中收藏已采纳的规则，即可在这里跨项目查看。')
          : view === 'highlights'
            ? empty('star', '还没有提炼摘要', '进入项目导入记录并整理，或直接浏览已导入的记录。') +
              `<button id="seeAll" class="secondary">查看全部记录</button>`
            : empty('inbox', '没有符合条件的记录', '打开项目可以导入或更新本机记录。');
    if ($('chooseFirst')) $('chooseFirst').onclick = pickFolder;
    if ($('seeAll')) $('seeAll').onclick = () => setView('records');
    return;
  }
  $('feed').innerHTML = items
    .map((m, i) => {
      const project = projects.find((p) => p.id === m.project);
      const status =
        m.state !== 'pending' ? states[m.state] : m.peer ? '有分歧' : m.title ? '待确认' : '未采纳';
      return `<button class="entry" data-result="${i}">
   <span class="entryLabel"><span title="${esc(project.path)}">${icon('folder')}${esc(projectLabel(project))}</span>
   <span class="${m.state}">${status}</span></span>
   ${m.title ? `<strong>${esc(m.title)}</strong>` : ''}<span class="entryText">${esc(m.content)}</span>
   ${icon('right')}</button>`;
    })
    .join('');
  $('feed').onclick = (e) => {
    const b = e.target.closest('[data-result]');
    if (!b) return;
    const { id, project, state, title, peer } = items[+b.dataset.result];
    goToProject(project, { id, state, summary: !!title, conflict: !!peer });
  };
}
function setView(next) {
  clearTimeout(searchTimer);
  view = next;
  for (const b of $('views').children) b.setAttribute('aria-pressed', b.dataset.view === view);
  pageOffset = 0;
  browse().catch(showError);
}
$('views').onclick = (e) => {
  if (e.target.dataset.view) setView(e.target.dataset.view);
};
$('findAll').oninput = () => {
  clearTimeout(searchTimer);
  feedSeq++;
  searchTimer = setTimeout(() => setView($('findAll').value.trim() ? 'records' : 'highlights'), 180);
};
$('nextRows').onclick = () => {
  pageOffset += 30;
  browse().catch(showError);
};
$('prevRows').onclick = () => {
  pageOffset = Math.max(0, pageOffset - 30);
  browse().catch(showError);
};
async function startWorkspace() {
  const { projects: known, initial } = await api('projects');
  projects = known;
  if (!Number.isInteger(projectId)) projectId = initial || 0;
  const current = projects.find((p) => p.id === projectId);
  if (!current) projectId = 0;
  sessionStorage.setItem('scope', String(projectId));
  const focus = JSON.parse(sessionStorage.getItem('focusNote') || 'null');
  sessionStorage.removeItem('focusNote');
  if (window.memoraDesktop)
    window.ipc.postMessage('scope:' + projectId + ':' + (current ? projectLabel(current) : ''));
  document.querySelector('header nav').hidden = !current;
  $('home').hidden = !current;
  if (!current) {
    document.title = 'Memora · 全部项目';
    $('library').hidden = false;
    const saved = JSON.parse(sessionStorage.getItem('libraryView') || 'null');
    if (saved) {
      view = saved.view;
      pageOffset = saved.pageOffset;
      $('findAll').value = saved.search;
      for (const b of $('views').children) b.setAttribute('aria-pressed', b.dataset.view === view);
    }
    await refreshLibrary(known);
    if (saved) $('feed').scrollTop = saved.scroll;
    return;
  }
  $('backHome').title = current.path;
  $('home').title = current.path + ' · 全部项目';
  $('project').textContent = projectLabel(current);
  if (focus && focus.summary && ['active', 'pending'].includes(focus.state)) {
    shelf = focus.state === 'active' ? 'active' : focus.conflict ? 'conflict' : 'pending';
  }
  await showBrief();
  if (!focus) return;
  const row = document.querySelector(`[data-note="${focus.id}"]`);
  if (row) {
    (row.closest('.contrast') || row).classList.add('located');
    row.scrollIntoView({ block: 'center' });
  } else {
    switchPage(false);
    state = focus.state;
    await load(focus.id);
    if (selected !== focus.id) await openDetail(focus.id, true);
    $('inbox').classList.add('reading');
  }
}
startWorkspace().then(initChat).catch(showError);

$('filterFolders').oninput = () => {
  const term = $('filterFolders').value.trim().toLowerCase();
  for (const b of $('folders').children) b.hidden = !b.title.toLowerCase().includes(term);
};
