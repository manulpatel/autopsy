import react from '@vitejs/plugin-react';
import { defineConfig } from 'vitest/config';

// base './' makes the built site work from any sub-path (GitHub Pages serves
// it at /<repo>/). The site is fully static: no server, no API calls.
export default defineConfig({
  base: './',
  plugins: [react()],
  test: { environment: 'node' },
});
