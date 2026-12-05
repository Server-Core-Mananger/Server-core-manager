import React, { useEffect, useState } from 'react';
import { Theme } from '@astryxdesign/core/theme';
import { ToastViewport } from '@astryxdesign/core/Toast';
import { neutralTheme } from '@astryxdesign/theme-neutral/built';
import { AppShell } from '@astryxdesign/core/AppShell';

import ToolNav from './ToolNav.jsx';
import ServicesPage from './ServicesPage.jsx';
import OverviewPage from './OverviewPage.jsx';
import ProcessesPage from './ProcessesPage.jsx';
import LogsPage from './LogsPage.jsx';
import TasksPage from './TasksPage.jsx';
import FirewallPage from './FirewallPage.jsx';
import RegistryPage from './RegistryPage.jsx';
import TerminalPage from './TerminalPage.jsx';
import AccountsPage from './AccountsPage.jsx';
import AppsPage from './AppsPage.jsx';
import FilesPage from './FilesPage.jsx';
import { RolesPage } from './SimplePages.jsx';
import {
  CertificatesPage,
  NetworkPage,
  PerformancePage,
  StoragePage,
  UpdatesPage,
} from './SystemPages.jsx';

const pages = {
  overview: OverviewPage,
  services: ServicesPage,
  processes: ProcessesPage,
  logs: LogsPage,
  tasks: TasksPage,
  files: FilesPage,
  performance: PerformancePage,
  accounts: AccountsPage,
  network: NetworkPage,
  firewall: FirewallPage,
  storage: StoragePage,
  updates: UpdatesPage,
  certificates: CertificatesPage,
  registry: RegistryPage,
  roles: RolesPage,
  apps: AppsPage,
  terminal: TerminalPage,
};

function readRoute() {
  const raw = (window.location.hash || '').replace(/^#\/?/, '').trim();
  return raw || 'services';
}

function initialMode() {
  try {
    const saved = localStorage.getItem('scm-ui-mode');
    if (saved === 'light' || saved === 'dark') return saved;
  } catch {
    // localStorage 不可用时退回系统偏好
  }
  return window.matchMedia?.('(prefers-color-scheme: dark)').matches ? 'dark' : 'light';
}

export default function App() {
  const [mode, setMode] = useState(initialMode);
  const [route, setRoute] = useState(readRoute);

  useEffect(() => {
    const onHash = () => setRoute(readRoute());
    window.addEventListener('hashchange', onHash);
    return () => window.removeEventListener('hashchange', onHash);
  }, []);

  useEffect(() => {
    try {
      localStorage.setItem('scm-ui-mode', mode);
    } catch {
      // 忽略存储失败
    }
    document.documentElement.style.colorScheme = mode;
  }, [mode]);

  return (
    <Theme theme={neutralTheme} mode={mode}>
      <ToastViewport position="bottomEnd" maxVisible={3}>
        <AppShell
          height="fill"
          contentPadding={4}
          sideNav={
            <ToolNav
              mode={mode}
              route={route}
              onToggleMode={() => setMode((current) => (current === 'dark' ? 'light' : 'dark'))}
            />
          }
        >
          {React.createElement(pages[route] || ServicesPage)}
        </AppShell>
      </ToastViewport>
    </Theme>
  );
}
