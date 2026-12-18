import React, { useEffect, useMemo, useState } from 'react';
import { Heading } from '@astryxdesign/core/Heading';
import { Text } from '@astryxdesign/core/Text';
import { Button } from '@astryxdesign/core/Button';
import { TextInput } from '@astryxdesign/core/TextInput';
import { Selector } from '@astryxdesign/core/Selector';
import { Badge } from '@astryxdesign/core/Badge';
import { Card } from '@astryxdesign/core/Card';
import { Spinner } from '@astryxdesign/core/Spinner';
import { Toolbar } from '@astryxdesign/core/Toolbar';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { useToast } from '@astryxdesign/core/Toast';
import {
  Table,
  TableSelectionToolbar,
  useTableSelection,
  useTableSelectionState,
} from '@astryxdesign/core/Table';

import { getServices, serviceAction } from './api.js';
import usePolling from './usePolling.js';

const modeOptions = [
  { value: 'auto', label: '自动' },
  { value: 'manual', label: '手动' },
  { value: 'disabled', label: '禁用' },
];

function stateText(value) {
  const v = String(value || '');
  if (/run/i.test(v) || v.includes('运行中') || v.includes('正在运行')) return '运行中';
  if (/stop/i.test(v) || v.includes('停止')) return '已停止';
  if (v.includes('暂停')) return '已暂停';
  return v || '未知';
}

function stateVariant(value) {
  const text = stateText(value);
  if (text === '运行中') return 'success';
  if (text === '已暂停') return 'warning';
  return 'neutral';
}

function modeText(value) {
  const v = String(value || '').toLowerCase();
  if (v === 'auto' || v === 'automatic') return '自动';
  if (v === 'manual') return '手动';
  if (v === 'disabled') return '禁用';
  return value || '—';
}

export default function ServicesPage() {
  const showToast = useToast();
  const [services, setServices] = useState([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [query, setQuery] = useState('');
  const [busy, setBusy] = useState('');
  const [mode, setMode] = useState('auto');
  const [selectedKeys, setSelectedKeys] = useState(() => new Set());

  const load = async (silent = false) => {
    if (!silent) setLoading(true);
    try {
      setServices(await getServices());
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

  usePolling(() => load(true), 3000);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return services;
    return services.filter(
      (s) =>
        String(s.name || '').toLowerCase().includes(q) ||
        String(s.displayName || '').toLowerCase().includes(q)
    );
  }, [services, query]);

  const { selectionConfig, selectionState } = useTableSelectionState({
    data: filtered,
    idKey: 'name',
    selectedKeys,
    setSelectedKeys,
    getRowLabel: (item) => item.displayName || item.name,
  });
  const selectionPlugin = useTableSelection(selectionConfig);

  const columns = useMemo(
    () => [
      {
        key: 'name',
        header: '服务名',
        renderCell: (s) => <Text type="code">{s.name}</Text>,
      },
      { key: 'displayName', header: '显示名' },
      {
        key: 'state',
        header: '状态',
        renderCell: (s) => (
          <Badge label={stateText(s.state)} variant={stateVariant(s.state)} />
        ),
      },
      {
        key: 'startMode',
        header: '启动类型',
        renderCell: (s) => modeText(s.startMode),
      },
    ],
    []
  );

  const runBulk = async (op, label, extra = '') => {
    const names = [...selectionState.selectedKeys];
    if (!names.length) return;
    setBusy(op);
    const failed = [];
    for (const name of names) {
      try {
        await serviceAction(op, name, extra);
      } catch (e) {
        failed.push(`${name}：${e.message || e}`);
      }
    }
    await load();
    setBusy('');
    if (failed.length) {
      showToast({
        body: `${label}：${names.length - failed.length} 个成功，${failed.length} 个失败。${failed[0]}`,
        type: 'error',
        isAutoHide: false,
      });
    } else {
      showToast({ body: `${label}完成（${names.length} 个服务）` });
      selectionState.clearSelection();
    }
  };

  const toolbar = (
    <Toolbar
      label="服务筛选与刷新"
      startContent={
        <TextInput
          label="筛选服务"
          isLabelHidden
          placeholder="按服务名或显示名筛选"
          value={query}
          onChange={setQuery}
          hasClear
          startIcon="search"
          width={320}
        />
      }
      endContent={
        <HStack gap={2} vAlign="center">
          <Text type="supporting" color="secondary">
            共 {filtered.length} / {services.length} 个服务
          </Text>
          <Button label="刷新" onClick={load} isLoading={loading} />
        </HStack>
      }
    />
  );

  let body;
  if (loading && services.length === 0) {
    body = (
      <Card padding={8} elevation="low">
        <VStack gap={3} hAlign="center">
          <Spinner size="lg" label="正在读取服务列表…" />
        </VStack>
      </Card>
    );
  } else if (error && services.length === 0) {
    body = (
      <Card variant="red" padding={4} elevation="low">
        <VStack gap={3}>
          <Text weight="semibold">读取服务失败</Text>
          <Text type="supporting">{error}</Text>
          <HStack gap={2}>
            <Button label="重试" variant="primary" onClick={load} />
          </HStack>
        </VStack>
      </Card>
    );
  } else {
    body = (
      <VStack gap={3}>
        {selectionState.hasSelection ? (
          <TableSelectionToolbar
            selection={selectionState}
            renderSelectionLabel={(count) => `已选 ${count} 个服务`}
            clearLabel="清除选择"
            startContent={
              <HStack gap={2} wrap="wrap" vAlign="center">
                <Button
                  label="启动"
                  variant="primary"
                  isDisabled={!!busy}
                  isLoading={busy === 'start'}
                  onClick={() => runBulk('start', '启动')}
                />
                <Button
                  label="停止"
                  isDisabled={!!busy}
                  isLoading={busy === 'stop'}
                  onClick={() => runBulk('stop', '停止')}
                />
                <Button
                  label="重启"
                  isDisabled={!!busy}
                  isLoading={busy === 'restart'}
                  onClick={() => runBulk('restart', '重启')}
                />
                <Selector
                  label="启动类型"
                  isLabelHidden
                  options={modeOptions}
                  value={mode}
                  onChange={(value) => setMode(value || 'auto')}
                  width={120}
                />
                <Button
                  label="应用启动类型"
                  isDisabled={!!busy}
                  isLoading={busy === 'startup'}
                  onClick={() => runBulk('startup', '设置启动类型', mode)}
                />
              </HStack>
            }
          />
        ) : null}

        <Table
          data={filtered}
          columns={columns}
          idKey="name"
          plugins={{ selection: selectionPlugin }}
          density="compact"
          hasHover
          textOverflow="truncate"
          emptyState="没有匹配的服务"
        />
        {error ? (
          <Card variant="red" padding={3}>
            <Text type="supporting">{error}</Text>
          </Card>
        ) : null}
      </VStack>
    );
  }

  return (
    <VStack gap={4}>
      <div>
        <Heading level={1}>服务</Heading>
        <Text type="supporting" color="secondary" as="p">
          启动、停止、重启本机服务，或修改启动类型。勾选一行后可执行批量操作。
        </Text>
      </div>
      {toolbar}
      {body}
    </VStack>
  );
}
