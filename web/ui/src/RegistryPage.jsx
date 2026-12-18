import React, { useEffect, useState } from 'react';
import { Heading } from '@astryxdesign/core/Heading';
import { Text } from '@astryxdesign/core/Text';
import { Button } from '@astryxdesign/core/Button';
import { Card } from '@astryxdesign/core/Card';
import { Spinner } from '@astryxdesign/core/Spinner';
import { TextInput } from '@astryxdesign/core/TextInput';
import { Selector } from '@astryxdesign/core/Selector';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { useToast } from '@astryxdesign/core/Toast';

import AutoTable from './AutoTable.jsx';
import { getTool, toolAction } from './api.js';
import usePolling from './usePolling.js';

const valueTypes = [
  { value: 'String', label: 'String' },
  { value: 'DWord', label: 'DWord' },
  { value: 'QWord', label: 'QWord' },
  { value: 'ExpandString', label: 'ExpandString' },
];

export default function RegistryPage() {
  const toast = useToast();
  const [path, setPath] = useState('HKLM:\\SOFTWARE');
  const [input, setInput] = useState('HKLM:\\SOFTWARE');
  const [data, setData] = useState(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [valueName, setValueName] = useState('');
  const [value, setValue] = useState('');
  const [valueType, setValueType] = useState('String');
  const [busy, setBusy] = useState(false);

  const load = async (target = path, silent = false) => {
    if (!silent) setLoading(true);
    try {
      const payload = await getTool('registry', { path: target });
      setData(payload.data || null);
      setError('');
      if (!silent) {
        setPath(payload.data?.Path || target);
        setInput(payload.data?.Path || target);
      }
    } catch (e) {
      setError(e.message || String(e));
    } finally {
      if (!silent) setLoading(false);
    }
  };

  useEffect(() => {
    load();
  }, []);

  usePolling(() => load(path, true), 5000);

  const open = () => load(input.trim() || 'HKLM:\\SOFTWARE');

  const write = async () => {
    if (!valueName) {
      toast({ body: '先填值名称', type: 'error' });
      return;
    }
    setBusy(true);
    try {
      const result = await toolAction('registry-write', {
        path,
        valueName,
        value,
        valueType,
      });
      toast({ body: result.message || '已写入' });
      await load(path);
    } catch (e) {
      toast({ body: e.message || String(e), type: 'error', isAutoHide: false });
    } finally {
      setBusy(false);
    }
  };

  const subKeys = data?.SubKeys || [];

  return (
    <VStack gap={4}>
      <div>
        <Heading level={1}>注册表</Heading>
        <Text type="supporting" color="secondary" as="p">
          浏览 HKLM / HKCU 下的键值，并写入 String / DWord / QWord / ExpandString。
        </Text>
      </div>

      <HStack gap={2} vAlign="end" wrap="wrap">
        <TextInput
          label="注册表路径"
          value={input}
          onChange={setInput}
          onEnter={open}
          width={420}
        />
        <Button label="打开" variant="primary" onClick={open} isLoading={loading} />
        {data?.Parent ? <Button label="上一级" onClick={() => load(data.Parent)} /> : null}
      </HStack>

      {error ? (
        <Card variant="red" padding={3}>
          <Text type="supporting">{error}</Text>
        </Card>
      ) : null}

      {loading && !data ? (
        <Card padding={6} elevation="low">
          <VStack gap={3} hAlign="center">
            <Spinner size="lg" label="正在读取注册表…" />
          </VStack>
        </Card>
      ) : (
        <>
          <Card padding={4} elevation="low">
            <VStack gap={2}>
              <Text type="label" weight="semibold">
                子键（{subKeys.length}）
              </Text>
              <HStack gap={2} wrap="wrap">
                {subKeys.map((key) => (
                  <Button
                    key={key.Name}
                    label={key.Name}
                    size="sm"
                    onClick={() => load(`${path}\\${key.Name}`)}
                  />
                ))}
                {subKeys.length === 0 ? (
                  <Text type="supporting" color="secondary">
                    没有子键
                  </Text>
                ) : null}
              </HStack>
            </VStack>
          </Card>

          <Card padding={4} elevation="low">
            <VStack gap={2}>
              <Text type="label" weight="semibold">
                值（{(data?.Values || []).length}）
              </Text>
              <AutoTable rows={data?.Values} emptyState="这个键没有值" />
            </VStack>
          </Card>

          <Card padding={4} elevation="low">
            <VStack gap={3}>
              <Text type="label" weight="semibold">
                写入值
              </Text>
              <HStack gap={2} vAlign="end" wrap="wrap">
                <TextInput
                  label="名称"
                  value={valueName}
                  onChange={setValueName}
                  width={200}
                />
                <TextInput
                  label="值"
                  value={value}
                  onChange={setValue}
                  width={320}
                />
                <Selector
                  label="类型"
                  options={valueTypes}
                  value={valueType}
                  onChange={(next) => setValueType(next || 'String')}
                  width={150}
                />
                <Button label="写入" variant="primary" onClick={write} isLoading={busy} />
              </HStack>
              <Text type="supporting" color="secondary">
                当前路径：{path}
              </Text>
            </VStack>
          </Card>
        </>
      )}
    </VStack>
  );
}
