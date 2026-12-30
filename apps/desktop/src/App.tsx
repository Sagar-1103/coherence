import { CoherenceLogo } from "./components/CoherenceLogo";
import "./App.css";

function App() {
  return (
    <main className="container">
      <div className="brand">
        <CoherenceLogo size={64} />
        <h1 className="title">Coherence Desktop</h1>
      </div>
    </main>
  );
}

export default App;
