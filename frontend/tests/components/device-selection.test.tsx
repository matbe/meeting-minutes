import { afterAll, afterEach, expect, mock, test } from 'bun:test';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
const originals = await Promise.all(['@tauri-apps/api/core', '@tauri-apps/api/event', '../../src/lib/analytics', '../../src/components/ui/tooltip', '../../src/components/ui/select'].map(async path =>
  [path, { ...await import(path) }] as const));
afterAll(() => { for (const [path, exports] of originals) mock.module(path, () => exports); });

// "Use Teams setting" is offered when the Teams detector reports support (Windows).
let teamsSupported = false;
mock.module('@tauri-apps/api/core', () => ({
  invoke: mock(async (command: string) => (command === 'get_teams_detection_status' ? { supported: teamsSupported } : [])),
}));
mock.module('@tauri-apps/api/event', () => ({ listen: mock(async () => () => {}) }));
mock.module('../../src/lib/analytics', () => ({ default: { track: async () => {} } }));
mock.module('../../src/components/ui/tooltip', () => ({ Tooltip: ({ children }: any) => <div>{children}</div>, TooltipTrigger: ({ children }: any) => <div>{children}</div>, TooltipContent: ({ children }: any) => <div>{children}</div> }));
mock.module('../../src/components/ui/select', () => ({
  Select: ({ children }: any) => <div>{children}</div>,
  SelectContent: ({ children }: any) => <div>{children}</div>,
  SelectItem: ({ children }: any) => <div>{children}</div>,
  SelectTrigger: ({ children }: any) => <div>{children}</div>,
  SelectValue: () => <span />,
}));
const { DeviceSelection, TEAMS_DEVICE } = await import('../../src/components/DeviceSelection');
const { encodeDeviceOption } = await import('../../src/lib/audioDevices');
let renderer: ReactTestRenderer | undefined;
afterEach(async () => {
  if (renderer) await act(async () => renderer!.unmount());
  Reflect.deleteProperty(globalThis, 'window');
  teamsSupported = false;
});
test('recording device settings render after loading without OS plugin internals', async () => {
  Object.defineProperty(globalThis, 'window', { configurable: true, value: {} });
  await act(async () => {
    renderer = create(<DeviceSelection selectedDevices={{ micDevice: null, systemDevice: null }} onDeviceChange={() => {}} />);
  });
  expect(JSON.stringify(renderer!.toJSON())).toContain('System Audio');
});

test('unavailable saved selections remain selected without resetting preferences', async () => {
  Object.defineProperty(globalThis, 'window', { configurable: true, value: {} });
  const changed = mock(() => {});
  await act(async () => {
    renderer = create(<DeviceSelection selectedDevices={{ micDevice: 'Old Mic (input)', systemDevice: null }} onDeviceChange={changed} />);
  });
  expect(JSON.stringify(renderer!.toJSON())).toContain('Old Mic (input)');
  expect(changed).not.toHaveBeenCalled();
});

const count = (text: string, part: string) => text.split(part).length - 1;
const noDevices = { micDevice: null, systemDevice: null };

test('Use Teams setting is offered for both roles only where Teams detection is supported', async () => {
  Object.defineProperty(globalThis, 'window', { configurable: true, value: {} });
  await act(async () => {
    renderer = create(<DeviceSelection selectedDevices={noDevices} onDeviceChange={() => {}} />);
  });
  expect(JSON.stringify(renderer!.toJSON())).not.toContain('Use Teams setting');
  await act(async () => renderer!.unmount());

  teamsSupported = true;
  await act(async () => {
    renderer = create(<DeviceSelection selectedDevices={noDevices} onDeviceChange={() => {}} />);
  });
  expect(count(JSON.stringify(renderer!.toJSON()), 'Use Teams setting')).toBe(2);
});

test('a saved Teams choice stays selected and is never listed as an unavailable device', async () => {
  Object.defineProperty(globalThis, 'window', { configurable: true, value: {} });
  const changed = mock(() => {});
  await act(async () => {
    renderer = create(<DeviceSelection selectedDevices={{ micDevice: TEAMS_DEVICE, systemDevice: TEAMS_DEVICE }} onDeviceChange={changed} />);
  });
  const rendered = JSON.stringify(renderer!.toJSON());
  expect(rendered).not.toContain('Unavailable');
  // Each picker's value is the value of its "Use Teams setting" option.
  const option = encodeDeviceOption(TEAMS_DEVICE);
  const pickers = renderer!.root.findAll((node) => typeof node.props.onValueChange === 'function');
  expect(pickers.map((picker) => picker.props.value)).toEqual([option, option]);
  expect(renderer!.root.findAll((node) => node.props.value === option && node.props.children === 'Use Teams setting')).toHaveLength(2);
  expect(changed).not.toHaveBeenCalled();
});

test('choosing Use Teams setting reports the Teams choice for that role only', async () => {
  Object.defineProperty(globalThis, 'window', { configurable: true, value: {} });
  teamsSupported = true;
  const changed = mock((_devices: { micDevice: string | null; systemDevice: string | null }) => {});
  await act(async () => {
    renderer = create(<DeviceSelection selectedDevices={noDevices} onDeviceChange={changed} />);
  });
  const [microphone, system] = renderer!.root.findAll((node) => typeof node.props.onValueChange === 'function');
  await act(async () => { microphone.props.onValueChange(encodeDeviceOption(TEAMS_DEVICE)); });
  expect(changed).toHaveBeenLastCalledWith({ micDevice: TEAMS_DEVICE, systemDevice: null });
  await act(async () => { system.props.onValueChange(encodeDeviceOption(TEAMS_DEVICE)); });
  expect(changed).toHaveBeenLastCalledWith({ micDevice: null, systemDevice: TEAMS_DEVICE });
});
