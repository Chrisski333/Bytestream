/** Default values and labels of connection settings. */
import type { TranslationKey } from './i18n/index.svelte';
import type { ConnectParams, Protocol, Site } from './types';

/** Protocols in the order of recommendation. */
export const protocols: { value: Protocol; label: TranslationKey; port: number }[] = [
  { value: 'ftpsExplicit', label: 'connect.ftpsExplicit', port: 21 },
  { value: 'sftp', label: 'connect.sftp', port: 22 },
  { value: 'ftpsImplicit', label: 'connect.ftpsImplicit', port: 990 },
  { value: 'ftp', label: 'connect.ftp', port: 21 },
];

export function defaultPort(protocol: Protocol): number {
  return protocols.find(({ value }) => value === protocol)?.port ?? 21;
}

export function newParams(): ConnectParams {
  return {
    protocol: 'ftpsExplicit',
    host: '',
    port: 0,
    username: '',
    password: '',
    keyFile: '',
    activeMode: false,
    encoding: 'utf8',
    listHidden: false,
  };
}

export function newSite(): Site {
  return {
    id: '',
    name: '',
    group: '',
    params: newParams(),
    savePassword: false,
    localFolder: '',
    remoteFolder: '',
    notes: '',
  };
}
