import { render } from 'preact';
import { App } from './App';
import { Gate } from './components/Gate';
import { GuestRoom } from './components/GuestRoom';
import { WatchRoom } from './components/WatchRoom';
import { isGuestPage } from './guest';
import './styles.css';

const root = document.getElementById('app');
if (root) {
  render(
    window.location.pathname === '/watch' ? (
      <WatchRoom />
    ) : isGuestPage ? (
      <GuestRoom />
    ) : (
      <Gate>{(user, setUser) => <App user={user} onUserChanged={setUser} />}</Gate>
    ),
    root
  );
}
