// Examples: ready-made questions, answered live on this installation's data.
import ExamplesGallery from '../components/ExamplesGallery';

export default function ExamplesPage() {
  return (
    <div className="page page--examples">
      <header className="page__head">
        <div>
          <h1 className="page__title">Examples</h1>
          <p className="page__sub">Questions you can ask, answered with your own data. Open one to change it, or add it to a dashboard.</p>
        </div>
      </header>
      <ExamplesGallery />
    </div>
  );
}
