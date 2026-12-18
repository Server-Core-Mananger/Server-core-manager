import React, { useEffect, useMemo, useState } from 'react';
import { Heading } from '@astryxdesign/core/Heading';
import { Text } from '@astryxdesign/core/Text';
import { Button } from '@astryxdesign/core/Button';
import { Badge } from '@astryxdesign/core/Badge';
import { Card } from '@astryxdesign/core/Card';
import { Spinner } from '@astryxdesign/core/Spinner';
import { TextInput } from '@astryxdesign/core/TextInput';
import { Selector } from '@astryxdesign/core/Selector';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { useToast } from '@astryxdesign/core/Toast';
import {
  Table,
  TableSelectionToolbar,
  useTableSelection,
  useTableSelectionState,
} from '@astryxdesign/core/Table';

import AutoTable from './AutoTable.jsx';
import { getTool, postForm, toolAction } from './api.js';
import usePolling from './usePolling.js';

export default function FirewallPage() {
  const toast = useToast();
  const [data, setData] = useState(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [query, setQuery] = useState('');
  const [busy, setBusy] = useState('');
  const [selectedKeys, setSelectedKeys] = useState(() => new Set());
  const [ruleName, setRuleName] = useState('');
  const [rulePort, setRulePort] = useState('');
  const [ruleProtocol, setRuleProtocol] = useState('TCP');
  const [ruleAction, setRuleAction] = useState('Allow');
  const [ruleProfile, setRuleProfile] = useState('Any');

  const load = async (silent = false) => {
    if (!silent) setLoading(true);
    try {
      const payload = await getTool('firewall');
      setData(payload.data || null);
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

  const rules = data?.Rules || [];
  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return rules;
    return rules.filter((row) =>
      Object.values(row).some((value) => String(value ?? '').toLowerCase().includes(q))
    );
  }, [rules, query]);

  const keyOf = (row) => String(row.Name || '');
  const { selectionConfig, selectionState } = useTableSelectionState({
    data: filtered,
    idKey: 'Name',
    selectedKeys,
    setSelectedKeys,
    getRowLabel: (row) => row.DisplayName || row.Name,
  });
  const selectionPlugin = useTableSelection(selectionConfig);

  const run = async (enabled) => {
    const names = [...selectionState.selectedKeys];
    if (!names.length) return;
    setBusy(enabled ? 'enable' : 'disable');
    const failed = [];
    for (const name of names) {
      try {
        await toolAction(enabled ? 'fw-enable' : 'fw-disable', { name });
      } catch (e) {
        failed.push(`${name}：${e.message || e}`);
      }
    }
    await load();
    setBusy('');
    if (failed.length) toast({ body: failed[0], type: 'error', isAutoHide: false });
    else {
      toast({ body: `${enabled ? '启用' : '禁用'}完成（${names.length} 条）` });
      selectionState.clearSelection();
    }
  };

  const createRule = async () => {
    if (!ruleName.trim() || !rulePort.trim()) {
      toast({ body: '规则名和端口不能为空', type: 'error' });
      return;
    }
    setBusy('create');
    try {
      const result = await postForm('/api/fwcreate', {
        name: ruleName,
        port: rulePort,
        protocol: ruleProtocol,
        action: ruleAction,
        profile: ruleProfile,
      });
      toast({ body: result.message || '已创建规则' });
      setRuleName('');
      setRulePort('');
      await load();
    } catch (e) {
      toast({ body: e.message || String(e), type: 'error', isAutoHide: false });
    } finally {
      setBusy('');
    }
  };

  const columns = [
    { key: 'Name', header: '规则名' },
    { key: 'DisplayName', header: '显示名' },
    {
      key: 'Enabled',
      header: '状态',
      renderCell: (row) => (
        <Badge
          label={String(row.Enabled) === 'True' || row.Enabled === true ? '已启用' : '已禁用'}
          variant={String(row.Enabled) === 'True' || row.Enabled === true ? 'success' : 'neutral'}
        />
      ),
    },
    { key: 'Direction', header: '方向' },
    { key: 'Action', header: '操作' },
    { key: 'Profile', header: '配置文件' },
    { key: 'LocalPort', header: '本地端口' },
  ];

  return (
    <VStack gap={4}>
      <div>
        <Heading level={1}>防火墙</Heading>
        <Text type="supporting" color="secondary" as="p">
          配置文件与规则表。非管理员读取规则可能被拒绝；启用/禁用规则需要管理员权限。
        </Text>
      </div>

      {data?.Error || error ? (
        <Card variant="red" padding={3}>
          <Text type="supporting">{data?.Error || error}</Text>
        </Card>
      ) : null}

      <Card padding={4} elevation="low">
        <VStack gap={2}>
          <Text type="label" weight="semibold">
            配置文件
          </Text>
          <AutoTable rows={data?.Profiles} emptyState="没有配置文件数据" />
        </VStack>
      </Card>

      <Card padding={4} elevation="low">
        <VStack gap={3}>
          <Text type="label" weight="semibold">
            新建入站端口规则
          </Text>
          <HStack gap={2} wrap="wrap" vAlign="end">
            <TextInput label="规则名" value={ruleName} onChange={setRuleName} width={220} />
            <TextInput label="端口" value={rulePort} onChange={setRulePort} placeholder="80,443" width={140} />
            <Selector
              label="协议"
              options={[{ value: 'TCP', label: 'TCP' }, { value: 'UDP', label: 'UDP' }]}
              value={ruleProtocol}
              onChange={(value) => setRuleProtocol(value || 'TCP')}
              width={110}
            />
            <Selector
              label="动作"
              options={[{ value: 'Allow', label: '允许' }, { value: 'Block', label: '阻止' }]}
              value={ruleAction}
              onChange={(value) => setRuleAction(value || 'Allow')}
              width={120}
            />
            <Selector
              label="配置文件"
              options={[
                { value: 'Any', label: '全部' },
                { value: 'Domain', label: '域' },
                { value: 'Private', label: '专用' },
                { value: 'Public', label: '公用' },
              ]}
              value={ruleProfile}
              onChange={(value) => setRuleProfile(value || 'Any')}
              width={120}
            />
            <Button label="创建规则" variant="primary" onClick={createRule} isLoading={busy === 'create'} />
          </HStack>
          <Text type="supporting" color="secondary">
            需要管理员权限；同名规则会先删除再按当前参数重建。
          </Text>
        </VStack>
      </Card>

      <HStack gap={3} vAlign="center" wrap="wrap">
        <TextInput
          label="筛选规则"
          isLabelHidden
          placeholder="按规则名 / 端口筛选"
          value={query}
          onChange={setQuery}
          hasClear
          startIcon="search"
          width={320}
        />
        <Button label="刷新" onClick={load} isLoading={loading} />
        <Text type="supporting" color="secondary">
          共 {filtered.length} / {rules.length} 条规则
        </Text>
      </HStack>

      {selectionState.hasSelection ? (
        <TableSelectionToolbar
          selection={selectionState}
          renderSelectionLabel={(count) => `已选 ${count} 条规则`}
          clearLabel="清除选择"
          startContent={
            <HStack gap={2}>
              <Button
                label="启用"
                variant="primary"
                isDisabled={!!busy}
                isLoading={busy === 'enable'}
                onClick={() => run(true)}
              />
              <Button
                label="禁用"
                isDisabled={!!busy}
                isLoading={busy === 'disable'}
                onClick={() => run(false)}
              />
            </HStack>
          }
        />
      ) : null}

      {loading && rules.length === 0 ? (
        <Card padding={6} elevation="low">
          <VStack gap={3} hAlign="center">
            <Spinner size="lg" label="正在读取防火墙规则…" />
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
          textOverflow="truncate"
          emptyState="没有匹配的规则"
        />
      )}
    </VStack>
  );
}
