import { mount } from 'svelte';
import './app.css';
import App from './App.svelte';
import { captureTokenFromUrl } from './lib/api';

captureTokenFromUrl();

export default mount(App, { target: document.getElementById('app')! });
