let modelStatus, checkingModels = false;
function describeModels({ chat, embedding }) {
  return '对话与整理 · ' + (chat.model || chat.error) + '\n向量检索 · ' + (embedding.model || embedding.error) +
    (chat.error === '需要认证' ? '\n请在启动时设置 MEMORA_CHAT_KEY_FILE 和 MEMORA_CHAT_KEY_PORT。' : '');
}
async function checkModels(settings) {
  if (checkingModels) return;
  checkingModels = true;
  updateActions();
  $('modelStatus').textContent = '正在检测模型…';
  try {
    modelStatus = await api('models', { settings });
    const { chat, embedding } = modelStatus;
    $('modelStatus').textContent =
      '对话 ' + (chat.model ? '可用' : chat.error) + ' · 向量 ' + (embedding.model ? '可用' : embedding.error);
    if ($('modelReport')) {
      $('modelReport').textContent = (settings ? '已保存。' : '') + describeModels(modelStatus);
    }
    if (settings) $('progress').textContent = '';
  } catch (e) {
    $('modelStatus').textContent = '检测失败';
    if ($('modelReport')) $('modelReport').textContent = e.message;
    else showError(e);
  } finally {
    checkingModels = false;
    if (notebook) updateActions();
  }
}
$('modelSettings').onclick = () => {
  const dialog = $('dialog');
  if (dialog.open) return;
  dialog.innerHTML = `<form id="localModels">
    <h2>本机模型设置</h2>
    <p>同一数据库的项目共用这些设置。仅连接 127.0.0.1，请使用可信的离线服务。</p>
    <label>对话与整理端口<input type="number" required min="1" max="65535" id="chatPort"></label>
    <label>对话模型 ID<input id="modelId" maxlength="512" placeholder="留空使用目录中的首个模型" autocomplete="off"></label>
    <label>向量端口<input type="number" required min="1" max="65535" id="embeddingPort"></label>
    <p>向量服务需提供 Qwen3-Embedding-0.6B-Q8_0。检测仅读取模型目录。</p>
    <div id="modelReport" role="status"></div>
    <div class="buttons"><button type="button" id="closeModels">关闭</button><button class="primary" id="saveModels">保存并检测</button></div>
  </form>`;
  const config = modelStatus?.settings;
  $('chatPort').value = config?.chat ?? 18884;
  $('modelId').value = config?.model ?? '';
  $('embeddingPort').value = config?.embedding ?? 18885;
  $('closeModels').onclick = () => dialog.close();
  $('localModels').onsubmit = (event) => {
    event.preventDefault();
    $('modelReport').textContent = '正在检测模型…';
    checkModels({
      chat: $('chatPort').valueAsNumber,
      model: $('modelId').value.trim(),
      embedding: $('embeddingPort').valueAsNumber,
    });
  };
  $('modelReport').textContent = modelStatus ? describeModels(modelStatus) : '尚未检测';
  dialog.showModal();
};
