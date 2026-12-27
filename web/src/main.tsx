import { render } from 'preact';
import { App } from './App';
import { GuestRoom } from './components/GuestRoom';
import { KeyGate } from './components/KeyGate';
import { isGuestPage } from './guest';
import './styles.css';

const root = document.getElementById('app');
if (root) {
  render(
    isGuestPage ? (
      <GuestRoom />
    ) : (
      <KeyGate>
        <App />
      </KeyGate>
    ),
    root
  );
}
