import React, { useEffect, useMemo, useState } from 'react';
import { Heading } from '@astryxdesign/core/Heading';
import { Text } from '@astryxdesign/core/Text';
import { Button } from '@astryxdesign/core/Button';
import { TextInput } from '@astryxdesign/core/TextInput';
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

import { getJson, getTool } from './api.js';
import usePolling from './usePolling.js';

export default function AppsPage() {
  const toast = useToast();
  const [rows, setRows] = useState([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [query, setQuery] = useState('');
  const [selectedKeys, setSelectedKeys] = useState(() => new Set());
  const [command, setCommand] = useState(null);
  const [commandLoading, setCommandLoading] = useState(false);

  const load = async (silent = false) => {
    if (!silent) setLoading(true);
    try {
      const payload = await getTool('apps');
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

  usePolling(() => load(true), 30000);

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

  const showCommand = async () => {
    const target = selected[0];
    if (!target) return;
    setCommandLoading(true);
    try {
      const payload = await getJson('/api/appcmd', { name: target.Name });
      setCommand(payload);
    } catch (e) {
      toast({ body: e.message || String(e), type: 'error', isAutoHide: false });
    } finally {
      setCommandLoading(false);
    }
  };

  const columns = [
    { key: 'Name', header: '名称' },
    { key: 'Version', header: '版本' },
    { key: 'Publisher', header: '发布者' },
    { key: 'InstallDate', header: '安装日期' },
  ];

  return (
    <VStack gap={4}>
      <div>
        <Heading level={1}>已装应用</Heading>
        <Text type="supporting" color="secondary" as="p">
          从注册表 Uninstall 读取的程序清单（最多 600 条）。选中后可查看卸载命令，工具不会自动执行。
        </Text>
      </div>

      <HStack gap={2} vAlign="center" wrap="wrap">
        <TextInput
          label="筛选"
          isLabelHidden
          placeholder="按名称 / 发布者筛选"
          value={query}
          onChange={setQuery}
          hasClear
          startIcon="search"
          width={300}
        />
        <Button label="刷新" onClick={load} isLoading={loading} />
        <Text type="supporting" color="secondary">
          共 {filtered.length} / {rows.length} 项
        </Text>
      </HStack>

      {selectionState.hasSelection ? (
        <TableSelectionToolbar
          selection={selectionState}
          renderSelectionLabel={(count) => `已选 ${count} 个程序`}
          clearLabel="清除选择"
          startContent={
            <Button
              label="查看卸载命令"
              variant="primary"
              isDisabled={!selected.length}
              isLoading={commandLoading}
              onClick={showCommand}
            />
          }
        />
      ) : null}

      {command ? (
        <Card padding={4} elevation="low">
          <VStack gap={2}>
            <HStack gap={2} vAlign="center">
              <Text weight="semibold">{command.name}</Text>
              <Button label="关闭" size="sm" onClick={() => setCommand(null)} />
            </HStack>
            <pre className="term-output">{command.command}</pre>
            <Text type="supporting" color="secondary">
              复制到管理员终端里执行；卸载程序由第三方提供，本工具不代执行。
            </Text>
          </VStack>
        </Card>
      ) : null}

      {error ? (
        <Card variant="red" padding={3}>
          <Text type="supporting">{error}</Text>
        </Card>
      ) : null}

      {loading && rows.length === 0 ? (
        <Card padding={6} elevation="low">
          <VStack gap={3} hAlign="center">
            <Spinner size="lg" label="正在读取程序清单…" />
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
          emptyState="没有程序"
        />
      )}
    </VStack>
  );
}
