import react from '@vitejs/plugin-react';
import { defineConfig } from 'vitest/config';

// base './' makes the built site work at a domain root or under any sub-path (the
// site is deployed to Cloudflare Pages). Fully static: no server, no API calls.
export default defineConfig({
  base: './',
  plugins: [react()],
  test: { environment: 'node' },
});
