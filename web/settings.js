const modelRoles = {
  chat: ['整理与对话', '支持结构化输出的 GGUF 对话模型'],
  embed: ['向量检索', 'Qwen3-Embedding-0.6B · Q8_0'],
  rerank: ['结果重排', 'BGE-reranker-v2-m3 · Q8_0'],
};
let chosenRole = 'chat', modelTimer, refreshId = 0;
function openSettings() {
  const dialog = $('dialog');
  if (dialog.open && !$('syncSummary')) return;
  if (dialog.open) dialog.close();
  dialog.innerHTML = `<section class="connectPanel" id="settingsPanel">
    <div class="line"><h2>本地模型</h2><button id="closeSettings" aria-label="关闭">${icon('x')}</button></div>
    <details id="endpoints"><summary>对话与向量服务设置</summary><div id="endpointFields"></div></details>
    <div class="setupHead"><b>llama.cpp</b><button id="runtime" class="secondary" ${window.memoraDesktop ? '' : 'hidden'}>选择程序</button></div>
    <small class="localFile" id="runtimePath">正在检测…</small>
    <div id="roles" class="choices">${Object.entries(modelRoles).map(([role,[title]])=>
      `<button data-role="${role}">${title}</button>`).join('')}</div>
    <div id="modelControls" aria-live="polite"></div>
    <div class="error" id="modelError" role="alert"></div>
    <small>${icon('lock')} 仅从本机加载权重。请使用可信程序和模型，退出工作台会停止由它启动的服务。</small>
    <section id="desktopUpdate" ${window.memoraDesktop ? '' : 'hidden'}></section>
  </section>`;
  dialog.showModal();
  setupEndpoints();
  dialog.addEventListener('close', () => {
    if (dialog.open && $('settingsPanel')) return;
    clearTimeout(modelTimer);
    if (projectId && !$('brief').hidden) showBrief();
  }, { once:true });
  $('closeSettings').onclick = () => dialog.close();
  $('runtime').onclick = () => window.ipc.postMessage('pick-runtime');
  $('roles').onclick = (e) => {
    const b = e.target.closest('[data-role]');
    if (!b) return;
    chosenRole = b.dataset.role;
    refreshModels();
  };
  refreshModels();
  if (window.memoraDesktop) window.ipc.postMessage('updates:state');
}
$('settings').onclick = openSettings;
function pickWeight(path) {
  if ($('dialog').open && $('modelControls')) refreshModels('save', path);
}
async function refreshModels(action='status', path, enabled) {
  const target = $('modelControls');
  if (!target || !$('dialog').open) return;
  const id = ++refreshId;
  clearTimeout(modelTimer);
  $('modelError').textContent = '';
  const role = chosenRole;
  for (const b of $('roles').children) b.setAttribute('aria-pressed', b.dataset.role === role);
  try {
    const {items,server} = await api('models',{request:{action,role,path,enabled}});
    if (id !== refreshId || !target.isConnected || !$('dialog').open) return;
    const item = items.find(m=>m.role===role);
    $('runtimePath').textContent = server || (window.memoraDesktop
      ? '请选择本机的 llama-server 可执行文件。' : '未找到 llama-server。请设置 MEMORA_LLAMA_SERVER 后重启工作台。');
    const loading = item.owned && !item.online;
    const status = item.online ? (item.owned ? '运行中' : '外部服务') : loading ? '加载中…' : '未启动';
    target.innerHTML = `<div class="setupHead"><code>127.0.0.1:${item.port}</code>
      <span class="badge">${status}</span></div>
      <p>${esc(modelRoles[role][1])}</p>
      ${role === 'embed' ? '<small>由 Memora 启动后，会自动为最近打开的 Git 项目补齐代码向量。外部服务仅供手动使用。</small>' : ''}
      ${item.online ? `<b class="localFile">${esc(item.online)}</b>` : ''}
      ${item.path ? `<small class="localFile">${esc(item.path)}</small>` : ''}
      ${!window.memoraDesktop && !item.owned ? '<input id="weightPath" placeholder="GGUF 文件的绝对路径" aria-label="GGUF 文件路径">' : ''}
      ${item.path && server ? `<div class="setupHead"><label><input id="startWithApp" type="checkbox" ${item.startup ? 'checked' : ''}> 随工作台启动</label></div>` : ''}
      <div class="buttons">
        <button id="modelRefresh" aria-label="重新检测">${icon('refresh')}</button>
        ${item.owned ? '<button class="secondary" id="stopModel">停止服务</button>' :
          `${item.path ? '<button id="forgetModel" title="仅移除记录，保留模型文件">移除记录</button>' : ''}
           <button class="secondary" id="chooseWeight">${window.memoraDesktop ? '选择模型' : '保存路径'}</button>
           ${!item.online ? `<button class="primary" id="startModel" ${!server || !item.path ? 'disabled' : ''}>启动</button>` : ''}`}
      </div>`;
    $('modelError').textContent = item.error || '';
    if ($('startWithApp')) $('startWithApp').onchange = e => refreshModels('startup',undefined,e.target.checked);
    $('modelRefresh').onclick = () => refreshModels();
    if ($('chooseWeight')) $('chooseWeight').onclick = () => window.memoraDesktop
      ? window.ipc.postMessage('pick-model') : pickWeight($('weightPath').value.trim());
    for (const op of ['start','stop','forget']) {
      const b = $(op+'Model');
      if (b) b.onclick = () => refreshModels(op);
    }
    if (loading) modelTimer = setTimeout(() => refreshModels(), 2000);
  } catch(err) {
    if ($('modelError')) $('modelError').textContent=err.message;
  }
}

function showUpdate(state) {
  if (!window.memoraDesktop) return;
  const box=$('desktopUpdate');
  if (!$('dialog').open || !box) {
    if (state.available && !state.busy) toast('发现新版 Memora，打开设置查看');
    return;
  }
  box.innerHTML=`<div class="setupHead"><b>桌面应用更新</b><small>v${esc(state.version)}</small></div>
    <label><input type="checkbox" id="autoUpdate" ${state.enabled?'checked':''} ${state.busy?'disabled':''}> 启动时自动检查并下载 GitHub 正式版</label>
    <p role="status">${esc(state.message)}</p>
    <div class="buttons"><button class="secondary" id="checkUpdate" ${state.busy?'disabled':''}>检查更新</button>
    ${state.available && state.installed ? `<button class="primary" id="applyUpdate">${state.ready?'重启安装':'下载并重启'}</button>` : ''}</div>
    ${state.available && !state.installed ? '<small>请在安装后的 Memora.app 中更新。</small>' : ''}`;
  $('autoUpdate').onchange=e=>window.ipc.postMessage('updates:'+(e.target.checked?'enable':'disable'));
  $('checkUpdate').onclick=()=>window.ipc.postMessage('updates:check');
  if ($('applyUpdate')) {
    $('applyUpdate').disabled = state.busy;
    $('applyUpdate').onclick=()=>{
      box.innerHTML=`<p>${state.ready?"安装":"下载并安装"} v${esc(state.available)} 后重启。未保存的编辑和正在进行的任务会中断。</p>
        <div class="buttons"><button id="later">取消</button><button class="primary" id="restartNow">确认更新</button></div>`;
      $('later').onclick=()=>showUpdate(state);
      $('restartNow').onclick=()=>window.ipc.postMessage('updates:install');
    };
  }
}
window.showUpdate=showUpdate;
