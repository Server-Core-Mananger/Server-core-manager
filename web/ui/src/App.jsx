import React, { Suspense, lazy, useEffect, useState } from 'react';
import { Theme } from '@astryxdesign/core/theme';
import { ToastViewport } from '@astryxdesign/core/Toast';
import { neutralTheme } from '@astryxdesign/theme-neutral/built';
import { AppShell } from '@astryxdesign/core/AppShell';
import { Spinner } from '@astryxdesign/core/Spinner';

import ToolNav from './ToolNav.jsx';

// 按页面懒加载，减少首屏 JS；导航到某页时再下载对应分包。
const ServicesPage = lazy(() => import('./ServicesPage.jsx'));
const OverviewPage = lazy(() => import('./OverviewPage.jsx'));
const ProcessesPage = lazy(() => import('./ProcessesPage.jsx'));
const LogsPage = lazy(() => import('./LogsPage.jsx'));
const TasksPage = lazy(() => import('./TasksPage.jsx'));
const FirewallPage = lazy(() => import('./FirewallPage.jsx'));
const RegistryPage = lazy(() => import('./RegistryPage.jsx'));
const TerminalPage = lazy(() => import('./TerminalPage.jsx'));
const AccountsPage = lazy(() => import('./AccountsPage.jsx'));
const AppsPage = lazy(() => import('./AppsPage.jsx'));
const FilesPage = lazy(() => import('./FilesPage.jsx'));
const PerformancePage = lazy(() => import('./PerformancePage.jsx'));
const RolesPage = lazy(() => import('./SimplePages.jsx').then((m) => ({ default: m.RolesPage })));
const NetworkPage = lazy(() => import('./SystemPages.jsx').then((m) => ({ default: m.NetworkPage })));
const StoragePage = lazy(() => import('./SystemPages.jsx').then((m) => ({ default: m.StoragePage })));
const UpdatesPage = lazy(() => import('./SystemPages.jsx').then((m) => ({ default: m.UpdatesPage })));
const CertificatesPage = lazy(() => import('./SystemPages.jsx').then((m) => ({ default: m.CertificatesPage })));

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
          <Suspense
            fallback={
              <div style={{ padding: 32, display: 'flex', justifyContent: 'center' }}>
                <Spinner size="lg" label="正在加载页面…" />
              </div>
            }
          >
            {React.createElement(pages[route] || ServicesPage)}
          </Suspense>
        </AppShell>
      </ToastViewport>
    </Theme>
  );
}
