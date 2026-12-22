let modelStatus, checkingModels;
function describeModels({ chat, embedding }) {
  return '对话与整理 · ' + (chat.model || chat.error) + '\n向量检索 · ' + (embedding.model || embedding.error) +
    (chat.error === '需要认证' ? '\n请在启动时设置 MEMORA_CHAT_KEY_FILE 和 MEMORA_CHAT_KEY_PORT。' : '');
}
async function checkModels(settings) {
  if (checkingModels) return checkingModels;
  checkingModels = api('model_status', { settings });
  updateActions();
  $('modelStatus').textContent = '正在检测模型…';
  try {
    modelStatus = await checkingModels;
    const { chat, embedding } = modelStatus;
    const label = service => service.model ? '可用'
      : service.error === '无法连接模型服务' ? '未连接' : service.error;
    $('modelStatus').textContent = '对话 ' + label(chat) + ' · 向量 ' + label(embedding);
    if ($('modelReport')) {
      $('modelReport').textContent = (settings ? '已保存。' : '') + describeModels(modelStatus);
    }
    if (settings) $('progress').textContent = '';
  } catch (e) {
    $('modelStatus').textContent = '检测失败';
    if ($('modelReport')) $('modelReport').textContent = e.message;
    else showError(e);
  } finally {
    checkingModels = null;
    updateActions();
  }
}
$('modelSettings').onclick = () => {
  openSettings();
  if ($('endpoints')) $('endpoints').open = true;
};
async function setupEndpoints() {
  const fields = $('endpointFields');
  if (!modelStatus) await checkModels();
  if (!fields.isConnected) return;
  if (!modelStatus) {
    fields.textContent = '无法读取设置，请重新打开设置重试。';
    return;
  }
  fields.innerHTML = `<form id="localModels">
    <p>同一数据库共用设置。仅连接 127.0.0.1，请使用可信的离线服务。自动整理和代码向量只使用 Memora 启动的服务，并绑定这里保存的对话与向量端口。</p>
    <label>对话与整理端口<input type="number" required min="1" max="65535" id="chatPort"></label>
    <label>对话模型 ID<input id="modelId" maxlength="512" placeholder="留空使用目录中的首个模型" autocomplete="off"></label>
    <label>向量端口<input type="number" required min="1" max="65535" id="embeddingPort"></label>
    <label>重排端口<input type="number" required min="1" max="65535" id="rerankPort"></label>
    <label>Laya 端口<input type="number" required min="1" max="65535" id="layaPort"></label>
    <p>向量服务需提供 Qwen3-Embedding-0.6B-Q8_0。检测仅读取模型目录。</p>
    <div id="modelReport" role="status"></div>
    <div class="buttons"><button class="primary" id="saveModels">保存并检测</button></div>
  </form>`;
  const config = modelStatus.settings;
  $('chatPort').value = config.chat;
  $('modelId').value = config.model;
  $('embeddingPort').value = config.embedding;
  $('rerankPort').value = config.rerank;
  $('layaPort').value = config.laya;
  $('localModels').onsubmit = (event) => {
    event.preventDefault();
    $('modelReport').textContent = '正在检测模型…';
    checkModels({
      chat: $('chatPort').valueAsNumber,
      model: $('modelId').value.trim(),
      embedding: $('embeddingPort').valueAsNumber,
      rerank: $('rerankPort').valueAsNumber,
      laya: $('layaPort').valueAsNumber,
    });
  };
  $('modelReport').textContent = describeModels(modelStatus);
  updateActions();
}
