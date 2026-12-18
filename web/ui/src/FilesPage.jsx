import React, { useEffect, useMemo, useRef, useState } from 'react';
import { Heading } from '@astryxdesign/core/Heading';
import { Text } from '@astryxdesign/core/Text';
import { Button } from '@astryxdesign/core/Button';
import { TextInput } from '@astryxdesign/core/TextInput';
import { Card } from '@astryxdesign/core/Card';
import { Spinner } from '@astryxdesign/core/Spinner';
import { Badge } from '@astryxdesign/core/Badge';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { useToast } from '@astryxdesign/core/Toast';
import {
  Table,
  TableSelectionToolbar,
  useTableSelection,
  useTableSelectionState,
} from '@astryxdesign/core/Table';

import { getJson, postForm } from './api.js';
import usePolling from './usePolling.js';

export default function FilesPage() {
  const toast = useToast();
  const uploadRef = useRef(null);
  const [path, setPath] = useState('C:\\');
  const [pathInput, setPathInput] = useState('C:\\');
  const [dir, setDir] = useState(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [query, setQuery] = useState('');
  const [newFolder, setNewFolder] = useState('');
  const [busy, setBusy] = useState('');
  const [selectedKeys, setSelectedKeys] = useState(() => new Set());
  const [editor, setEditor] = useState(null);

  const load = async (target = path, silent = false) => {
    if (!silent) setLoading(true);
    try {
      const payload = await getJson('/api/files', { path: target });
      setDir(payload);
      setError('');
      if (!silent) {
        setPath(payload.path);
        setPathInput(payload.path);
        setSelectedKeys(new Set());
      }
    } catch (e) {
      if (!silent) setError(e.message || String(e));
    } finally {
      if (!silent) setLoading(false);
    }
  };

  useEffect(() => {
    load(path);
  }, []);

  usePolling(() => load(path, true), 10000);

  const items = dir?.items || [];
  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return items;
    return items.filter((row) => String(row.name).toLowerCase().includes(q));
  }, [items, query]);

  const { selectionConfig, selectionState } = useTableSelectionState({
    data: filtered,
    idKey: 'fullName',
    selectedKeys,
    setSelectedKeys,
    getRowLabel: (row) => row.name,
  });
  const selectionPlugin = useTableSelection(selectionConfig);

  const selected = useMemo(
    () => filtered.filter((row) => selectionState.selectedKeys.has(row.fullName)),
    [filtered, selectionState.selectedKeys]
  );
  const first = selected[0] || null;

  const act = async (op, payload = {}, successText = '完成') => {
    setBusy(op);
    try {
      const result = await postForm('/api/files/act', { op, dir: path, ...payload });
      toast({ body: result.message || successText });
      await load(result.path || path);
      return true;
    } catch (e) {
      toast({ body: e.message || String(e), type: 'error', isAutoHide: false });
      return false;
    } finally {
      setBusy('');
    }
  };

  const openItem = (row) => {
    if (row.isDir) load(row.fullName);
    else editFile(row);
  };

  const editFile = async (row) => {
    setBusy('edit');
    try {
      const payload = await getJson('/api/files/text', { path: row.fullName });
      setEditor(payload);
    } catch (e) {
      toast({ body: e.message || String(e), type: 'error', isAutoHide: false });
    } finally {
      setBusy('');
    }
  };

  const saveEditor = async () => {
    if (!editor) return;
    setBusy('save');
    try {
      const result = await postForm('/api/files/save', { path: editor.path, text: editor.text });
      toast({ body: result.message || '已保存' });
      setEditor(null);
      await load(path);
    } catch (e) {
      toast({ body: e.message || String(e), type: 'error', isAutoHide: false });
    } finally {
      setBusy('');
    }
  };

  const rename = async () => {
    if (!first) return;
    const next = window.prompt('新名称', first.name);
    if (!next || next === first.name) return;
    await act('rename', { path: first.fullName, name: next }, '已重命名');
  };

  const remove = async () => {
    if (!selected.length) return;
    if (!window.confirm(`确定删除选中的 ${selected.length} 项？文件夹会连同内容一起删除。`)) return;
    for (const row of selected) {
      await act('delete', { path: row.fullName }, '已删除');
    }
  };

  const makeFolder = async () => {
    const name = newFolder.trim();
    if (!name) return;
    if (await act('mkdir', { name }, '已创建文件夹')) setNewFolder('');
  };

  const upload = async () => {
    const files = uploadRef.current?.files;
    if (!files || files.length === 0) {
      toast({ body: '先选择要上传的文件', type: 'error' });
      return;
    }
    setBusy('upload');
    const form = new FormData();
    form.append('dir', path);
    for (const file of files) form.append('file', file, file.name);
    try {
      const res = await fetch('/api/files/upload', {
        method: 'POST',
        credentials: 'same-origin',
        body: form,
      });
      const payload = await res.json();
      if (!res.ok || payload.ok === false) throw new Error(payload.message || `HTTP ${res.status}`);
      toast({ body: payload.message || '已上传' });
      if (uploadRef.current) uploadRef.current.value = '';
      await load(path);
    } catch (e) {
      toast({ body: e.message || String(e), type: 'error', isAutoHide: false });
    } finally {
      setBusy('');
    }
  };

  const columns = [
    {
      key: 'name',
      header: '名称',
      renderCell: (row) => (
        <Button
          label={row.name}
          variant="ghost"
          size="sm"
          onClick={() => openItem(row)}
        />
      ),
    },
    {
      key: 'isDir',
      header: '类型',
      renderCell: (row) => (
        <Badge label={row.isDir ? '文件夹' : row.type || '文件'} variant={row.isDir ? 'info' : 'neutral'} />
      ),
    },
    { key: 'size', header: '大小' },
    { key: 'modified', header: '修改时间' },
  ];

  return (
    <VStack gap={4}>
      <div>
        <Heading level={1}>文件</Heading>
        <Text type="supporting" color="secondary" as="p">
          浏览、编辑、上传、下载、压缩与解压。删除文件夹会连同内容一起删除。
        </Text>
      </div>

      <HStack gap={2} vAlign="end" wrap="wrap">
        <TextInput label="路径" value={pathInput} onChange={setPathInput} onEnter={() => load(pathInput)} width={420} />
        <Button label="打开" variant="primary" onClick={() => load(pathInput)} isLoading={loading} />
        {dir?.parent ? <Button label="上一级" onClick={() => load(dir.parent)} /> : null}
        <Button label="刷新" onClick={() => load(path)} isLoading={loading} />
      </HStack>

      {(dir?.drives || []).length ? (
        <HStack gap={2} wrap="wrap">
          {dir.drives.map((drive) => (
            <Button
              key={drive.Name}
              size="sm"
              label={`${drive.Name} ${drive.Label || ''}（可用 ${drive.FreeGB} GB）`}
              onClick={() => load(`${drive.Name}\\`)}
            />
          ))}
        </HStack>
      ) : null}

      {error ? (
        <Card variant="red" padding={3}>
          <Text type="supporting">{error}</Text>
        </Card>
      ) : null}

      {editor ? (
        <Card padding={4} elevation="low">
          <VStack gap={3}>
            <HStack gap={2} vAlign="center" wrap="wrap">
              <Text weight="semibold">{editor.path}</Text>
              <Badge label={`${editor.encoding || '文本'} · ${editor.lines} 行`} variant="neutral" />
              {editor.truncated ? <Badge label="已截断（前 256 KB）" variant="warning" /> : null}
            </HStack>
            <textarea
              className="term-input"
              spellCheck={false}
              rows={18}
              value={editor.text}
              onChange={(event) => setEditor({ ...editor, text: event.target.value })}
            />
            <HStack gap={2}>
              <Button label="保存" variant="primary" onClick={saveEditor} isLoading={busy === 'save'} />
              <Button label="关闭" onClick={() => setEditor(null)} />
            </HStack>
          </VStack>
        </Card>
      ) : null}

      <HStack gap={2} vAlign="end" wrap="wrap">
        <TextInput
          label="筛选"
          isLabelHidden
          placeholder="按名称筛选"
          value={query}
          onChange={setQuery}
          hasClear
          startIcon="search"
          width={260}
        />
        <TextInput
          label="新建文件夹"
          isLabelHidden
          placeholder="新文件夹名"
          value={newFolder}
          onChange={setNewFolder}
          width={200}
        />
        <Button label="新建文件夹" onClick={makeFolder} isLoading={busy === 'mkdir'} />
        <input ref={uploadRef} type="file" multiple className="file-picker" />
        <Button label="上传" onClick={upload} isLoading={busy === 'upload'} />
      </HStack>

      {selectionState.hasSelection ? (
        <TableSelectionToolbar
          selection={selectionState}
          renderSelectionLabel={(count) => `已选 ${count} 项`}
          clearLabel="清除选择"
          startContent={
            <HStack gap={2} wrap="wrap">
              <Button label="打开" variant="primary" isDisabled={!first} onClick={() => first && openItem(first)} />
              <Button
                label="下载"
                isDisabled={!first}
                onClick={() => {
                  if (first) window.location = `/api/download?path=${encodeURIComponent(first.fullName)}`;
                }}
              />
              <Button label="编辑" isDisabled={!first || first.isDir} onClick={() => first && editFile(first)} />
              <Button label="重命名" isDisabled={!first} onClick={rename} />
              <Button label="压缩" isDisabled={!first} onClick={() => first && act('zip', { path: first.fullName }, '已压缩')} isLoading={busy === 'zip'} />
              <Button label="解压" isDisabled={!first || !/\.zip$/i.test(first.name)} onClick={() => first && act('unzip', { path: first.fullName }, '已解压')} isLoading={busy === 'unzip'} />
              <Button label="删除" variant="destructive" isDisabled={!selected.length} onClick={remove} isLoading={busy === 'delete'} />
            </HStack>
          }
        />
      ) : null}

      {loading && items.length === 0 ? (
        <Card padding={6} elevation="low">
          <VStack gap={3} hAlign="center">
            <Spinner size="lg" label="正在读取目录…" />
          </VStack>
        </Card>
      ) : (
        <Table
          data={filtered}
          columns={columns}
          idKey="fullName"
          plugins={{ selection: selectionPlugin }}
          density="compact"
          hasHover
          emptyState="这个目录是空的"
        />
      )}
      {dir?.truncated ? (
        <Text type="supporting" color="secondary">
          目录内容较多，只显示前 {dir.total} 项。
        </Text>
      ) : null}
    </VStack>
  );
}
