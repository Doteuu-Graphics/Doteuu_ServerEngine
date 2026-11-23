import { mount } from 'svelte';
import './app.css';
import App from './App.svelte';

// 토큰은 lib/api.ts가 불러와지는 순간 URL에서 읽는다
export default mount(App, { target: document.getElementById('app')! });
