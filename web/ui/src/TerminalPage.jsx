import React, { useState } from 'react';
import { Heading } from '@astryxdesign/core/Heading';
import { Text } from '@astryxdesign/core/Text';
import { Button } from '@astryxdesign/core/Button';
import { Badge } from '@astryxdesign/core/Badge';
import { Card } from '@astryxdesign/core/Card';
import { Spinner } from '@astryxdesign/core/Spinner';
import { HStack, VStack } from '@astryxdesign/core/Stack';
import { useToast } from '@astryxdesign/core/Toast';

import { postForm } from './api.js';

const defaultCommand =
  'Get-Service | Where-Object Status -eq Running | Select-Object -First 5';

export default function TerminalPage() {
  const toast = useToast();
  const [command, setCommand] = useState(defaultCommand);
  const [output, setOutput] = useState('');
  const [exitCode, setExitCode] = useState(null);
  const [loading, setLoading] = useState(false);

  const run = async () => {
    if (!command.trim()) return;
    setLoading(true);
    setOutput('');
    setExitCode(null);
    try {
      const result = await postForm('/api/exec', { command });
      setOutput(result.output || '（没有输出）');
      setExitCode(result.exitCode ?? 0);
    } catch (e) {
      setOutput(e.message || String(e));
      setExitCode(-1);
      toast({ body: e.message || String(e), type: 'error', isAutoHide: false });
    } finally {
      setLoading(false);
    }
  };

  return (
    <VStack gap={4}>
      <div>
        <Heading level={1}>PowerShell</Heading>
        <Text type="supporting" color="secondary" as="p">
          以面板服务账户身份运行，最长 60 秒；输出上限 60 KB。
        </Text>
      </div>

      <Card padding={4} elevation="low">
        <VStack gap={3}>
          <Text type="label" weight="semibold">
            命令
          </Text>
          <textarea
            className="term-input"
            spellCheck={false}
            value={command}
            onChange={(event) => setCommand(event.target.value)}
            rows={8}
          />
          <HStack gap={2} vAlign="center">
            <Button label="执行" variant="primary" onClick={run} isLoading={loading} />
            {exitCode !== null ? (
              <Badge
                label={`退出码 ${exitCode}`}
                variant={exitCode === 0 ? 'success' : 'error'}
              />
            ) : null}
            <Text type="supporting" color="secondary">
              不会弹出新窗口；请只运行你确认安全的命令。
            </Text>
          </HStack>
        </VStack>
      </Card>

      <Card padding={4} elevation="low">
        <VStack gap={2}>
          <Text type="label" weight="semibold">
            输出
          </Text>
          {loading ? (
            <HStack gap={2} vAlign="center">
              <Spinner size="sm" />
              <Text type="supporting">正在执行…</Text>
            </HStack>
          ) : (
            <pre className="term-output">{output || '（尚未执行）'}</pre>
          )}
        </VStack>
      </Card>
    </VStack>
  );
}
