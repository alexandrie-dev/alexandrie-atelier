import { mergeConfig } from 'vite';
import base from '../vite.config.ts';

export default (environment) => mergeConfig(base(environment), {
  cacheDir: process.env.HOH_UPDATE_VITE_CACHE,
});
