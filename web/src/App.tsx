// Routes. One lazily loaded file per page under pages/ — to build out a placeholder
// page, edit only its own file.
import { Component, lazy, Suspense, type ErrorInfo, type ReactNode } from 'react';
import { Navigate, Route, Routes, useLocation } from 'react-router-dom';
import { Shell } from './components/Shell';
import { Empty, ErrorState, Loading } from './components/States';

const DashboardsPage = lazy(() => import('./pages/DashboardsPage'));
const DashboardPage = lazy(() => import('./pages/DashboardPage'));
const ExplorePage = lazy(() => import('./pages/ExplorePage'));
const ExamplesPage = lazy(() => import('./pages/ExamplesPage'));
const LivePage = lazy(() => import('./pages/LivePage'));
const EventsPage = lazy(() => import('./pages/EventsPage'));
const FunnelsPage = lazy(() => import('./pages/FunnelsPage'));
const RetentionPage = lazy(() => import('./pages/RetentionPage'));
const FlowsPage = lazy(() => import('./pages/FlowsPage'));
const SessionsPage = lazy(() => import('./pages/SessionsPage'));
const LogsPage = lazy(() => import('./pages/LogsPage'));
const TracesPage = lazy(() => import('./pages/TracesPage'));
const UptimePage = lazy(() => import('./pages/UptimePage'));
const AlertsPage = lazy(() => import('./pages/AlertsPage'));
const AlertDetailPage = lazy(() => import('./pages/AlertDetailPage'));
const SqlPage = lazy(() => import('./pages/SqlPage'));
const PerformancePage = lazy(() => import('./pages/PerformancePage'));
const HelpPage = lazy(() => import('./pages/HelpPage'));
const SettingsPage = lazy(() => import('./pages/SettingsPage'));
const InsightsPage = lazy(() => import('./pages/InsightsPage'));
const ProjectsPage = lazy(() => import('./pages/ProjectsPage'));
const InvitePage = lazy(() => import('./pages/InvitePage'));

/** A crash in one page shows an inline error instead of a white screen. */
class ErrorBoundary extends Component<{ children: ReactNode; resetKey: string }, { error: Error | null }> {
  state = { error: null as Error | null };
  static getDerivedStateFromError(error: Error) {
    return { error };
  }
  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error(error, info.componentStack);
  }
  componentDidUpdate(prev: { resetKey: string }) {
    if (prev.resetKey !== this.props.resetKey && this.state.error) this.setState({ error: null });
  }
  render() {
    if (this.state.error) {
      return (
        <div className="page">
          <ErrorState message={this.state.error.message || 'This page crashed.'} onRetry={() => this.setState({ error: null })} />
        </div>
      );
    }
    return this.props.children;
  }
}

function Page({ children }: { children: ReactNode }) {
  const { pathname } = useLocation();
  return (
    <ErrorBoundary resetKey={pathname}>
      <Suspense fallback={<div className="page"><Loading /></div>}>{children}</Suspense>
    </ErrorBoundary>
  );
}

export function App() {
  return (
    <Routes>
      {/* An invitation link works signed in or not, so it stands outside the shell and its sign-in gate. */}
      <Route path="invite/:token" element={<Page><InvitePage /></Page>} />
      <Route element={<Shell />}>
        <Route index element={<Navigate to="/dashboards" replace />} />
        <Route path="dashboards" element={<Page><DashboardsPage /></Page>} />
        <Route path="dashboards/:id" element={<Page><DashboardPage /></Page>} />
        <Route path="insights" element={<Page><InsightsPage /></Page>} />
        <Route path="explore" element={<Page><ExplorePage /></Page>} />
        <Route path="examples" element={<Page><ExamplesPage /></Page>} />
        <Route path="live" element={<Page><LivePage /></Page>} />
        <Route path="events" element={<Page><EventsPage /></Page>} />
        <Route path="funnels" element={<Page><FunnelsPage /></Page>} />
        <Route path="retention" element={<Page><RetentionPage /></Page>} />
        <Route path="flows" element={<Page><FlowsPage /></Page>} />
        <Route path="sessions" element={<Page><SessionsPage /></Page>} />
        <Route path="logs" element={<Page><LogsPage /></Page>} />
        <Route path="traces" element={<Page><TracesPage /></Page>} />
        <Route path="uptime" element={<Page><UptimePage /></Page>} />
        <Route path="alerts" element={<Page><AlertsPage /></Page>} />
        <Route path="alerts/:id" element={<Page><AlertDetailPage /></Page>} />
        <Route path="sql" element={<Page><SqlPage /></Page>} />
        <Route path="performance" element={<Page><PerformancePage /></Page>} />
        <Route path="help" element={<Page><HelpPage /></Page>} />
        <Route path="settings" element={<Page><SettingsPage /></Page>} />
        <Route path="settings/:section" element={<Page><SettingsPage /></Page>} />
        <Route path="projects" element={<Page><ProjectsPage /></Page>} />
        <Route path="*" element={<div className="page"><Empty title="Page not found" hint="Pick a page from the navigation." /></div>} />
      </Route>
    </Routes>
  );
}
