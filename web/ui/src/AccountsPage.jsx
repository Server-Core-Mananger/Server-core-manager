import React, { useEffect, useMemo, useState } from 'react';
import { Heading } from '@astryxdesign/core/Heading';
import { Text } from '@astryxdesign/core/Text';
import { Button } from '@astryxdesign/core/Button';
import { TextInput } from '@astryxdesign/core/TextInput';
import { Selector } from '@astryxdesign/core/Selector';
import { Badge } from '@astryxdesign/core/Badge';
import { Card } from '@astryxdesign/core/Card';
import { Spinner } from '@astryxdesign/core/Spinner';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { useToast } from '@astryxdesign/core/Toast';
import {
  Table,
  TableSelectionToolbar,
  useTableSelection,
  useTableSelectionState,
} from '@astryxdesign/core/Table';

import { getTool, postForm } from './api.js';
import usePolling from './usePolling.js';

const actions = [
  { value: 'create', label: '新建用户' },
  { value: 'password', label: '重设密码' },
  { value: 'enable', label: '启用' },
  { value: 'disable', label: '禁用' },
  { value: 'delete', label: '删除' },
];

export default function AccountsPage() {
  const toast = useToast();
  const [rows, setRows] = useState([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [query, setQuery] = useState('');
  const [action, setAction] = useState('create');
  const [name, setName] = useState('');
  const [password, setPassword] = useState('');
  const [description, setDescription] = useState('');
  const [groups, setGroups] = useState('');
  const [busy, setBusy] = useState('');
  const [selectedKeys, setSelectedKeys] = useState(() => new Set());

  const load = async (silent = false) => {
    if (!silent) setLoading(true);
    try {
      const payload = await getTool('accounts');
      setRows(Array.isArray(payload.rows) ? payload.rows : []);
      setError('');
    } catch (e) {
      setError(e.message || String(e));
    } finally {
      if (!silent) setLoading(false);
    }
  };

  useEffect(() => {
    load();
  }, []);

  usePolling(() => load(true), 10000);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return rows;
    return rows.filter((row) =>
      Object.values(row).some((value) => String(value ?? '').toLowerCase().includes(q))
    );
  }, [rows, query]);

  const { selectionConfig, selectionState } = useTableSelectionState({
    data: filtered,
    idKey: 'Name',
    selectedKeys,
    setSelectedKeys,
    getRowLabel: (row) => row.Name,
  });
  const selectionPlugin = useTableSelection(selectionConfig);

  const selected = filtered.filter((row) => selectionState.selectedKeys.has(row.Name));
  const effectiveName = name || selected[0]?.Name || '';

  const submit = async () => {
    if (!effectiveName) {
      toast({ body: '先填用户名，或在表格里选中一个账户', type: 'error' });
      return;
    }
    if (action === 'create' && !password) {
      toast({ body: '新建用户必须设置密码', type: 'error' });
      return;
    }
    if (action === 'delete' && !window.confirm(`确定删除用户 ${effectiveName}？`)) return;
    setBusy(action);
    try {
      const result = await postForm('/api/accountact', {
        action,
        name: effectiveName,
        password,
        description,
        groups,
      });
      toast({ body: result.message || '完成' });
      setName('');
      setPassword('');
      setDescription('');
      setGroups('');
      await load();
    } catch (e) {
      toast({ body: e.message || String(e), type: 'error', isAutoHide: false });
    } finally {
      setBusy('');
    }
  };

  const columns = [
    { key: 'Name', header: '用户名' },
    {
      key: 'Enabled',
      header: '已启用',
      renderCell: (row) => (
        <Badge label={row.Enabled ? '是' : '否'} variant={row.Enabled ? 'success' : 'neutral'} />
      ),
    },
    { key: 'LastLogon', header: '上次登录' },
    { key: 'Groups', header: '所属组' },
    { key: 'Description', header: '描述' },
  ];

  return (
    <VStack gap={4}>
      <div>
        <Heading level={1}>用户和组</Heading>
        <Text type="supporting" color="secondary" as="p">
          新建、改密、启用/禁用、删除本地账户。写操作需要管理员权限。
        </Text>
      </div>

      <Card padding={4} elevation="low">
        <VStack gap={3}>
          <Text type="label" weight="semibold">
            账户操作
          </Text>
          <HStack gap={2} wrap="wrap" vAlign="end">
            <Selector
              label="操作"
              options={actions}
              value={action}
              onChange={(value) => setAction(value || 'create')}
              width={160}
            />
            <TextInput
              label="用户名"
              value={name}
              onChange={setName}
              placeholder={selected[0]?.Name || '选中行或手动输入'}
              width={200}
            />
            <TextInput label="密码" type="password" value={password} onChange={setPassword} width={200} />
            <TextInput label="描述" value={description} onChange={setDescription} width={240} />
            <TextInput label="加入组" value={groups} onChange={setGroups} placeholder="可选，逗号分隔" width={240} />
            <Button label="执行" variant="primary" onClick={submit} isLoading={!!busy} />
          </HStack>
          <Text type="supporting" color="secondary">
            选中一行时，用户名留空会自动使用该账户。
          </Text>
        </VStack>
      </Card>

      {selectionState.hasSelection ? (
        <TableSelectionToolbar
          selection={selectionState}
          renderSelectionLabel={(count) => `已选 ${count} 个账户`}
          clearLabel="清除选择"
          startContent={
            <HStack gap={2}>
              <Button
                label="禁用"
                isDisabled={!!busy}
                onClick={() => {
                  setName(selected[0]?.Name || '');
                  setAction('disable');
                }}
              />
              <Button
                label="启用"
                isDisabled={!!busy}
                onClick={() => {
                  setName(selected[0]?.Name || '');
                  setAction('enable');
                }}
              />
              <Button
                label="改密"
                isDisabled={!!busy}
                onClick={() => {
                  setName(selected[0]?.Name || '');
                  setAction('password');
                }}
              />
            </HStack>
          }
        />
      ) : null}

      <HStack gap={2} vAlign="center" wrap="wrap">
        <TextInput
          label="筛选"
          isLabelHidden
          placeholder="按用户名 / 描述筛选"
          value={query}
          onChange={setQuery}
          hasClear
          startIcon="search"
          width={280}
        />
        <Button label="刷新" onClick={load} isLoading={loading} />
        <Text type="supporting" color="secondary">
          共 {filtered.length} / {rows.length} 个账户
        </Text>
      </HStack>

      {error ? (
        <Card variant="red" padding={3}>
          <Text type="supporting">{error}</Text>
        </Card>
      ) : null}

      {loading && rows.length === 0 ? (
        <Card padding={6} elevation="low">
          <VStack gap={3} hAlign="center">
            <Spinner size="lg" label="正在读取账户…" />
          </VStack>
        </Card>
      ) : (
        <Table
          data={filtered}
          columns={columns}
          idKey="Name"
          plugins={{ selection: selectionPlugin }}
          density="compact"
          hasHover
          emptyState="没有账户"
        />
      )}
    </VStack>
  );
}
