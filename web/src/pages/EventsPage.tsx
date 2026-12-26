// Events: every raw row a visitor (or a service) produced, explorer style. The same
// component also browses requests, metrics and uptime checks through the dataset switcher.
import { RowsExplorer } from '../components/RowsExplorer';

const DATASETS = ['events', 'requests', 'metrics', 'checks'];

export default function EventsPage() {
  return (
    <RowsExplorer
      title="Events"
      blurb="Raw rows, newest first. Filter, facet and tail them; the address bar reproduces this view."
      datasets={DATASETS}
    />
  );
}
