// This page has no connection to a running service. Treat every label and
// snippet as untrusted text. Do not turn paths or file contents into markup.
(() => {
  'use strict'
  const $ = id => document.getElementById(id)
  const { report, lines } = JSON.parse($('payload').textContent)
  const { nodes, edges } = report
  const path = 'hops' in report
  const byId = new Map(nodes.map(n => [n.id, n]))
  const svgNS = 'http://www.w3.org/2000/svg'
  const viewport = $('viewport')
  const relation = { REFERENCES: '引用', CALLS: '调用', ASYNC_CALLS: '异步调用', HAS_STEP: '包含步骤',
    READS: '读取', WRITES: '写入', CONTAINS: '包含', DECLARES: '声明', IMPLEMENTS: '实现',
    SIMILAR_TO: '相似', DEPENDS_ON: '依赖', USES_TYPE: '使用类型', TESTS: '测试', MENTIONS: '提及' }
  const kinds = { code_symbol: '代码符号', table: '数据表', file: '源码文件', document: '文档',
    section: '章节', rule: '规则', step: '步骤', concept: '概念', workflow: '流程', decision: '决策' }
  const category = { extracted: '直接提取', inferred: '推断', ambiguous: '存在歧义' }
  const review = { pending: '待审核', approved: '已批准' }
  const warn = { not_found: '没有可用路径', depth_limit: '已达到搜索深度', search_limit: '已达到搜索上限' }
  const control = (tag, text, css) => {
    const el = document.createElement(tag)
    if (text != null) el.textContent = text
    if (css) el.className = css
    return el
  }
  const svg = (tag, attributes) => {
    const el = document.createElementNS(svgNS, tag)
    for (const [key, value] of Object.entries(attributes)) el.setAttribute(key, value)
    return el
  }
  const button = (label, css, action) => {
    const el = control('button', null, css)
    el.setAttribute('aria-label', label)
    el.title = label
    el.onclick = action
    return el
  }
  function icon(node) {
    const type = node.kind === 'table' || node.source_file.endsWith('.sql') ? 'data'
      : node.kind === 'code_symbol' || node.kind === 'file' ? 'code'
      : ['concept','rule','decision'].includes(node.kind) ? 'term' : 'doc'
    const shapes = {
      data: 'M4 6a8 3 0 1 0 16 0a8 3 0 1 0 -16 0v12a8 3 0 0 0 16 0V6 M4 12a8 3 0 0 0 16 0',
      doc: 'M5 3h10l4 4v14H5z M14 3v5h5 M9 12h6 M9 16h4',
      term: 'M12 2 2 12l10 10 10-10z M9 12h6',
      code: 'M7 7 2 12l5 5 M17 7l5 5-5 5 M14 4l-4 16'
    }
    const tile = control('span', null, 'icon ' + type)
    const glyph = svg('svg', { viewBox: '0 0 24 24', 'aria-hidden': 'true' })
    glyph.append(svg('path', { d: shapes[type] }))
    tile.append(glyph)
    return tile
  }
  const locationOf = n => n.source_file ? `${n.source_file}:${n.line}` : '项目记录'
  const showScore = e => e.confidence.toFixed(2)
  const pair = e => `${byId.get(e.source).label} → ${byId.get(e.target).label}`
  const weakest = edges.reduce((a, b) => !a || a.confidence > b.confidence ? b : a, null)
  const title = path ? [nodes[0], ...(nodes.length > 1 ? nodes.slice(-1) : [])]
    : report.seeds.map(s => byId.get(s))
  $('title').textContent = title.filter(Boolean).map(n => n.label).join(path ? ' → ' : ' · ')
    || warn[report.status] || '未找到匹配实体'
  document.title = $('title').textContent + ' · Memora'
  $('mode').textContent = report.calls_only ? '有向调用链' : path
    ? (report.weighted ? '证据加权路径' : '最短路径') : `${report.strategy.toUpperCase()} · 多跳查询`
  function metric(label, value) {
    const el = control('div', label, 'metric')
    el.prepend(control('b', value))
    $('stats').append(el)
  }
  metric('实体', nodes.length)
  metric(path ? '跳数' : '关系', edges.length)
  if (path && weakest) metric('最低置信度', showScore(weakest))
  if (!path) metric('最远跳数', Math.max(0, ...nodes.map(n => n.depth)))
  const notes = []
  if (report.truncated) notes.push('结果已截断')
  if (report.skipped_hubs) notes.push(`${report.skipped_hubs} 个高连接节点未展开`)
  if (edges.some(e => e.review_state === 'pending')) notes.push('包含待审核关系')
  if (edges.some(e => e.provenance === 'ambiguous')) notes.push('含有歧义的关系，请核实来源')
  if (edges.some(e => e.reversed)) notes.push('逆向遍历时箭头保留关系原方向')
  $('notice').textContent = notes.join(' · ') || (nodes.length ? '选择实体或关系，查看来源' : '本次查询未返回实体')
  for (const kind of [...new Set(edges.map(e => e.relation))].sort()) {
    $('filter').append(new Option(kind, kind))
  }
  const empty = report.calls_only && report.status === 'not_found' ? '没有找到从起点到终点的有向调用'
    : warn[report.status] || '没有匹配的实体'
  const cards = new Map()
  const connectors = new Map()
  const rows = new Map()
  const positions = new Map()
  let active = (path ? weakest : nodes[0]) || nodes[0]
  let width, height, scale = 1
  const eligible = e => !$('filter').value || $('filter').value === e.relation
  const related = (n, e) => e.source === n.id || e.target === n.id
  const hot = e => active === e || (active && related(active, e))
  function render() {
    cards.clear()
    connectors.clear()
    positions.clear()
    $('entities').replaceChildren()
    $('arcs').replaceChildren()
    if (!nodes.length) {
      $('entities').append(control('div', empty, 'empty'))
      return
    }
    const levels = []
    nodes.forEach((n, i) => (levels[path ? i : n.depth] ||= []).push(n))
    const count = Math.max(...Array.from(levels, l => l?.length || 0))
    const room = (w, h) => Math.min(viewport.clientWidth / w, viewport.clientHeight / h)
    const vertical = path || room(count * 262, levels.length * 115) >= room(levels.length * 320, count * 100)
    const columns = vertical ? count : levels.length
    const gap = vertical ? 22 : 80
    const available = (viewport.clientWidth / .79 - 40 - (columns - 1) * gap) / columns
    const w = path ? Math.min(418, Math.max(290, viewport.clientWidth - 40)) : Math.min(256, Math.max(182, available))
    const h = path ? 60 : 76
    const dx = w + gap
    const dy = h + (path ? 50 : vertical ? 43 : 28)
    width = (columns - 1) * dx + w + 40
    height = ((vertical ? levels.length : count) - 1) * dy + h + 36
    $('surface').style.width = width + 'px'
    $('surface').style.height = height + 'px'
    levels.forEach((level, depth) => level.forEach((node, index) => {
      const rank = (count - level.length) / 2 + index
      const x = 20 + (vertical ? rank : depth) * dx
      const y = 18 + (vertical ? depth : rank) * dy
      positions.set(node.id, { x, y })
      const box = button(node.label + ' · ' + locationOf(node), 'card', () => select(node))
      box.classList.toggle('compact', !path)
      const meta = control('span', null, 'meta')
      meta.append(control('strong', node.label), control('small', locationOf(node)))
      box.append(icon(node), meta)
      if (path) box.append(control('span', String(depth).padStart(2, '0'), 'index'))
      Object.assign(box.style, { width: w + 'px', height: h + 'px', left: x + 'px', top: y + 'px' })
      $('entities').append(box)
      cards.set(node, box)
    }))
    const pairs = new Map()
    edges.forEach(edge => {
      const a = positions.get(edge.source)
      const b = positions.get(edge.target)
      const key = JSON.stringify([edge.source,edge.target])
      const repeat = pairs.get(key) || 0
      pairs.set(key, repeat + 1)
      const offset = (repeat % 2 ? 1 : -1) * Math.ceil(repeat / 2) * 9
      let d, lx, ly
      if (vertical && a.y !== b.y) {
        const y = a.y < b.y ? a.y + h : a.y
        const end = a.y < b.y ? b.y : b.y + h
        const x = a.x + w / 2
        const ex = b.x + w / 2
        lx = (x + ex) / 2 + offset
        ly = (y + end) / 2
        d = `M${x} ${y} C${x+offset} ${ly} ${ex+offset} ${ly} ${ex} ${end}`
      } else if (vertical) {
        const x = a.x + w / 2 - 10
        const ex = b.x + w / 2 + 10
        const y = a.y + h
        lx = (x + ex) / 2
        ly = y + 16
        d = `M${x} ${y} C${x} ${y+21} ${ex} ${y+21} ${ex} ${y}`
      } else if (a.x === b.x) {
        const x = a.x + w
        const y = a.y + h / 2 - 10
        const ey = b.y + h / 2 + 10
        lx = x + 22
        ly = (y + ey) / 2
        d = `M${x} ${y} C${x+30} ${y} ${x+30} ${ey} ${x} ${ey}`
      } else {
        const x = a.x < b.x ? a.x + w : a.x
        const end = a.x < b.x ? b.x : b.x + w
        const y = a.y + h / 2
        const ey = b.y + h / 2
        lx = (x + end) / 2
        ly = (y + ey) / 2 + offset
        d = `M${x} ${y} C${lx} ${y+offset} ${lx} ${ey+offset} ${end} ${ey}`
      }
      const hit = svg('path', { d, class: 'hit' })
      hit.onclick = () => select(edge)
      const wire = svg('path', { d, class: 'wire' })
      const label = button(`${edge.relation} · ${pair(edge)}`, 'arcLabel', () => select(edge))
      label.textContent = path ? `${edge.relation}  ${showScore(edge)}` : edge.relation
      label.style.left = lx + 'px'
      label.style.top = ly + 'px'
      $('arcs').append(hit, wire)
      $('entities').append(label)
      connectors.set(edge, { hit, wire, label })
    })
    fit(path ? .79 : .73)
  }
  function zoom(value) {
    if (!width) return
    scale = Math.max(.08, Math.min(1.7, value))
    const x = Math.max(0, (viewport.clientWidth - width * scale) / 2)
    const y = Math.max(0, (viewport.clientHeight - height * scale) / 2)
    $('surface').style.transform = `translate(${x}px,${y}px) scale(${scale})`
    $('space').style.width = Math.ceil(width * scale + x) + 'px'
    $('space').style.height = Math.ceil(height * scale + y) + 'px'
    $('fit').textContent = Math.round(scale * 100) + '%'
  }
  function fit(floor) {
    zoom(Math.max(floor, Math.min(1, viewport.clientWidth / width, viewport.clientHeight / height)))
    viewport.scrollTo(0, 0)
  }
  $('fit').onclick = () => fit(0)
  $('less').onclick = () => zoom(scale / 1.2)
  $('more').onclick = () => zoom(scale * 1.2)
  function row(e) {
    const el = button(pair(e), 'row', () => select(e))
    const fact = control('div', e.relation, 'fact')
    fact.append(control('span', showScore(e)))
    el.append(fact, control('strong', pair(e)), control('span', locationOf(e), 'muted mono'))
    return el
  }
  function endpoint(n) {
    const el = button(n.label, 'trail', () => select(n, true))
    el.append(icon(n), control('strong', n.label))
    return el
  }
  function fields(pairs) {
    const dl = control('dl', null, 'details')
    for (const [key,value] of pairs) {
      if (value != null) dl.append(control('dt', key), control('dd', value))
    }
    return dl
  }
  function inspectEdge(e) {
    const el = $('detail')
    const title = control('div', null, 'fact')
    title.append(control('h2', relation[e.relation] || e.relation), control('div', showScore(e), 'score'))
    const path = control('div', null, 'pair')
    path.append(endpoint(byId.get(e.source)), control('span', '↓', 'arrow'), endpoint(byId.get(e.target)))
    const badge = [category[e.provenance], review[e.review_state], e.conditional ? '条件分支' : null].filter(Boolean)
    const isWarning = e.provenance === 'ambiguous' || e.review_state === 'pending'
    title.classList.toggle('warn', isWarning)
    el.append(control('span', badge.join(' · '), isWarning ? 'tag warn' : 'tag'), title, path)
    if (e.reversed) el.append(control('span', '本跳逆向遍历，图中显示原始方向。', 'muted'))
    if (e.rationale) el.append(control('h3', '文档中的理由'), control('div', e.rationale, 'muted'))
    el.append(control('h3', '证据位置'), control('div', locationOf(e), 'mono'))
    const code = lines?.[e.source_file]?.[e.line]
    if (code) el.append(control('pre', code))
    else if (lines) el.append(control('div', '本条未附源码', 'muted'))
    el.append(fields([['关系', e.relation], ['解析方式', e.resolution], ['来源类别', e.provenance], ['审核记录', e.review_id]]))
  }
  function inspectNode(n) {
    const el = $('detail')
    el.append(control('span', kinds[n.kind] || n.kind, 'tag'), control('h2', n.label),
      control('div', locationOf(n), 'mono'), fields([['类型', n.symbol_kind], ['标识', n.id]]))
    const matches = edges.filter(e => related(n, e) && eligible(e))
    const links = control('div', null, 'links')
    for (const e of matches) links.append(row(e))
    el.append(control('h3', `关联证据 · ${matches.length}`), links)
    for (const g of report.hyperedges || []) {
      if (!g.members.includes(n.id)) continue
      el.append(control('h3', '同一流程 · ' + g.label))
      const group = control('div', null, 'links')
      for (const id of g.members) if (id !== n.id && byId.has(id)) group.append(endpoint(byId.get(id)))
      el.append(group)
    }
  }
  function select(item, center = false) {
    active = item
    $('detail').replaceChildren()
    if (!active) {
      $('pager').hidden = true
      $('section').textContent = '查询详情'
      if (path) {
        $('detail').append(fields([['起点', report.source], ['终点', report.target], ['方向', report.direction],
          ['深度上限', report.max_depth], ['已访问状态', report.visited]]))
      } else $('detail').append(control('p', '请使用其他关键词或指定实体作为起点。', 'muted'))
      return
    }
    const edge = 'relation' in active
    const pool = edges.filter(eligible)
    const idx = pool.indexOf(item)
    $('pager').hidden = !edge
    $('counter').textContent = `${idx+1} / ${pool.length}`
    $('prev').disabled = idx <= 0
    $('next').disabled = idx === pool.length - 1
    $('prev').onclick = () => select(pool[idx-1], true)
    $('next').onclick = () => select(pool[idx+1], true)
    $('section').textContent = edge ? '证据详情' : '实体详情'
    if (edge) inspectEdge(active)
    else inspectNode(active)
    $('detail').scrollTop = 0
    const visible = new Set()
    for (const [e, entry] of connectors) {
      const show = eligible(e)
      const selected = show && hot(e)
      if (selected) {
        visible.add(e.source)
        visible.add(e.target)
      }
      entry.wire.style.display = entry.hit.style.display = show ? '' : 'none'
      entry.wire.classList.toggle('hot', selected)
      entry.wire.classList.toggle('faded', !path && !selected)
      entry.label.hidden = !show || (!path && active !== e)
      entry.label.classList.toggle('hot', active === e)
      const r = rows.get(e)
      r.hidden = !show
      r.classList.toggle('active', active === e)
    }
    for (const [n, item] of cards) {
      item.classList.toggle('hot', visible.has(n.id))
      item.classList.toggle('picked', n === active)
      item.classList.toggle('faded', !path && !visible.has(n.id) && n !== active)
    }
    if (center) {
      const box = cards.get(edge ? byId.get(active.source) : active)
      if (!viewport.hidden && box) {
        const a = viewport.getBoundingClientRect()
        const b = box.getBoundingClientRect()
        viewport.scrollBy(b.left - a.left + (b.width-a.width)/2, b.top - a.top + (b.height-a.height)/2)
      } else if (edge) rows.get(active).scrollIntoView({block:'nearest'})
    }
  }
  function switchMode(list) {
    $('diagram').setAttribute('aria-pressed', String(!list))
    $('list').setAttribute('aria-pressed', String(list))
    $('rows').hidden = !list
    viewport.hidden = list
    $('zoom').hidden = list || !nodes.length
    if (!list) {
      render()
      select(active,true)
    }
  }
  $('diagram').onclick = () => switchMode(false)
  $('list').onclick = () => switchMode(true)
  $('filter').onchange = () => select(edges.find(eligible) || nodes[0], true)
  if (!edges.length) {
    $('filter').hidden = true
    $('list').disabled = true
  }
  if (!nodes.length) $('zoom').hidden = true
  for (const edge of edges) {
    const entry = row(edge)
    $('rows').append(entry)
    rows.set(edge, entry)
  }
  render()
  select(active, !path)
  window.addEventListener('resize', () => {
    if (viewport.hidden) return
    render()
    select(active, true)
  })
})()
