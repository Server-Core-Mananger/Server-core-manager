import React from 'react';
import {
  Award,
  CalendarClock,
  Cpu,
  Database,
  Folder,
  Gauge,
  HardDrive,
  LayoutDashboard,
  Network,
  Package,
  Puzzle,
  RefreshCw,
  ScrollText,
  Server,
  Shield,
  Terminal,
  Users,
} from 'lucide-react';
import { SideNav, SideNavHeading, SideNavItem, SideNavSection } from '@astryxdesign/core/SideNav';
import LampToggle from './LampToggle.jsx';

const tools = [
  ['概览', '#/overview', LayoutDashboard],
  ['性能', '#/performance', Gauge],
  ['服务', '#/services', Server],
  ['进程', '#/processes', Cpu],
  ['事件', '#/logs', ScrollText],
  ['文件', '#/files', Folder],
  ['用户和组', '#/accounts', Users],
  ['网络', '#/network', Network],
  ['防火墙', '#/firewall', Shield],
  ['存储', '#/storage', HardDrive],
  ['更新', '#/updates', RefreshCw],
  ['计划任务', '#/tasks', CalendarClock],
  ['证书', '#/certificates', Award],
  ['注册表', '#/registry', Database],
  ['角色与功能', '#/roles', Puzzle],
  ['已装应用', '#/apps', Package],
  ['PowerShell', '#/terminal', Terminal],
];

export default function ToolNav({ mode, onToggleMode, route }) {
  return (
    <SideNav
      header={
        <SideNavHeading
          heading="SCM 服务器管理器"
          subheading={window.location.hostname}
        />
      }
      footer={<LampToggle mode={mode} onToggle={onToggleMode} />}
    >
      <SideNavSection title="本机工具">
        {tools.map(([label, href, Icon]) => (
          <SideNavItem
            key={href}
            label={label}
            href={href}
            icon={<Icon size={18} strokeWidth={1.8} />}
            isSelected={href === `#/${route}`}
          />
        ))}
      </SideNavSection>
    </SideNav>
  );
}
