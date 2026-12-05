export async function getJson(url, params = {}) {
  const qs = new URLSearchParams(params).toString();
  const res = await fetch(`${url}${qs ? `?${qs}` : ''}`, {
    headers: { Accept: 'application/json' },
    credentials: 'same-origin',
  });
  if (res.status === 401) {
    window.location.href = '/login';
    throw new Error('未登录');
  }
  const data = await readJson(res);
  if (!res.ok) throw new Error(data.error || `读取失败（HTTP ${res.status}）`);
  return data;
}

export async function postForm(url, data) {
  const body = new URLSearchParams(data);
  const res = await fetch(url, {
    method: 'POST',
    headers: { Accept: 'application/json' },
    credentials: 'same-origin',
    body,
  });
  if (res.status === 401) {
    window.location.href = '/login';
    throw new Error('未登录');
  }
  const payload = await readJson(res);
  if (!res.ok || payload.ok === false) {
    throw new Error(payload.message || `操作失败（HTTP ${res.status}）`);
  }
  return payload;
}

async function readJson(res) {
  try {
    return await res.json();
  } catch {
    return {};
  }
}

export async function getServices() {
  const res = await fetch('/api/services', {
    headers: { Accept: 'application/json' },
    credentials: 'same-origin',
  });
  if (res.status === 401) {
    window.location.href = '/login';
    throw new Error('未登录');
  }
  const data = await readJson(res);
  if (!res.ok) {
    throw new Error(data.error || `读取服务失败（HTTP ${res.status}）`);
  }
  return data.services || [];
}

export async function getTool(tool, params = {}) {
  const qs = new URLSearchParams(params).toString();
  const res = await fetch(`/api/tool/${encodeURIComponent(tool)}${qs ? `?${qs}` : ''}`, {
    headers: { Accept: 'application/json' },
    credentials: 'same-origin',
  });
  if (res.status === 401) {
    window.location.href = '/login';
    throw new Error('未登录');
  }
  const data = await readJson(res);
  if (!res.ok) throw new Error(data.error || `读取失败（HTTP ${res.status}）`);
  return data;
}

export async function toolAction(op, payload = {}) {
  const body = new URLSearchParams({ op, ...payload });
  const res = await fetch('/api/toolact', {
    method: 'POST',
    headers: { Accept: 'application/json' },
    credentials: 'same-origin',
    body,
  });
  if (res.status === 401) {
    window.location.href = '/login';
    throw new Error('未登录');
  }
  const data = await readJson(res);
  if (!res.ok || data.ok === false) throw new Error(data.message || `操作失败（HTTP ${res.status}）`);
  return data;
}

export async function serviceAction(op, name, mode = '') {
  // Pode 2.14 对 application/json 请求体解析失败会直接返回 400，
  // 这里与旧版 /api/act 保持一致，用表单编码提交。
  const body = new URLSearchParams({ op, name, mode });
  const res = await fetch('/api/svcact', {
    method: 'POST',
    headers: { Accept: 'application/json' },
    credentials: 'same-origin',
    body,
  });
  if (res.status === 401) {
    window.location.href = '/login';
    throw new Error('未登录');
  }
  const data = await readJson(res);
  if (!res.ok || data.ok === false) {
    throw new Error(data.message || `操作失败（HTTP ${res.status}）`);
  }
  return data;
}
