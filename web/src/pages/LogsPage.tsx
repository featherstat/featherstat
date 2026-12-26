// Logs: the row explorer fixed to the `logs` dataset (level stripe, monospace message).
import { RowsExplorer } from '../components/RowsExplorer';

const DATASETS = ['logs'];

export default function LogsPage() {
  return (
    <RowsExplorer
      title="Logs"
      blurb="Log lines from every service, newest first. A bare word searches the message."
      datasets={DATASETS}
    />
  );
}
