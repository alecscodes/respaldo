import '../css/app.css';
import { createInertiaApp, router } from '@inertiajs/react';

// Lets Inertia's injected <style> pass a strict CSP; the tag is also what Vite's dev client reads.
const nonce =
    typeof document === 'undefined'
        ? undefined
        : document.querySelector<HTMLMetaElement>('meta[property=csp-nonce]')?.nonce;

void createInertiaApp({
    nonce,
    serverHead: true,
    progress: {
        color: '#ff6a2b',
    },
});

if (import.meta.env.DEV && typeof document !== 'undefined') {
    document.addEventListener('laravel:restarted', (event) => {
        event.preventDefault();
        router.reload();
    });
}
