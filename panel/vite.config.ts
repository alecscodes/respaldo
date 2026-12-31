import inertia from '@inertiajs/vite';
import tailwindcss from '@tailwindcss/vite';
import react from '@vitejs/plugin-react';
import laravel from 'laravel-vite-plugin';
import { defineConfig } from 'vite';

export default defineConfig({
    plugins: [laravel({ input: 'resources/js/app.tsx', detectTls: false }), inertia(), react(), tailwindcss()],
    // The first browsers with light-dark(), which the colours are made with. Older ones would only see one theme.
    build: { cssTarget: ['chrome123', 'firefox120', 'safari17.5'] },
    server: { host: 'localhost', watch: { ignored: ['**/storage/**', '**/target/**'] } },
});
