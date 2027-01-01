import { mount } from 'svelte';
import './app.css';
import App from './App.svelte';
import Login from './components/Login.svelte';
import { needsLogin } from './lib/api';
import { prefs } from './lib/preferences.svelte';

// 토큰은 lib/api.ts가 불러와지는 순간 URL에서 읽는다
// 저장된 테마를 먼저 적용해 깜빡임을 줄이되, 엔진 응답이 늦어도 화면은 바로 띄운다
const PREFERENCES_WAIT_MS = 300;

const target = document.getElementById('app')!;

needsLogin().then((login) => {
  if (login) {
    mount(Login, { target });
    return;
  }
  Promise.race([prefs.load(), new Promise((resolve) => setTimeout(resolve, PREFERENCES_WAIT_MS))]).finally(() => mount(App, { target }));
});
