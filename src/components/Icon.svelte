<!-- Line icons drawn on a 16×16 grid in the colour of the surrounding text. -->
<script lang="ts" module>
  const paths = {
    folder:
      'M1.5 4a1 1 0 0 1 1-1h3.6l1.6 1.8h5.8a1 1 0 0 1 1 1V12a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1z',
    file: 'M4 1.5h5L12.5 5v9.5H4zM9 1.5V5h3.5',
    link: 'M4 1.5h5L12.5 5v9.5H4zM6.5 11 10 7.5M7.5 7.5H10V10',
    other: 'M3 3h10v10H3zM6 6h4v4H6z',
    files: 'M1.5 3h5.5v10H1.5zM9 3h5.5v10H9zM3.5 6h1.5M11 6h1.500M3.500 9H5M11 9h1.500',
    downloads: 'M8 2v8M4.500 7 8 10.500 11.500 7M2 11.500V14h12v-2.500',
    websites:
      'M8 1.500a6.500 6.500 0 1 0 0 13 6.500 6.500 0 0 0 0-13zM1.500 8h13M8 1.500c4 4 4 9 0 13M8 1.500c-4 4-4 9 0 13',
    settings: 'M2 4.500h7M12 4.500h2M2 11.500h2M7 11.500h7M10.500 3v3M5.500 10v3',
    up: 'M8 13V3M4 7l4-4 4 4',
    refresh: 'M13.500 8A5.500 5.500 0 1 1 11.800 4M12 1.500V4.500H9',
    newFolder:
      'M1.500 4a1 1 0 0 1 1-1h3.600l1.600 1.800h5.800a1 1 0 0 1 1 1V12a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1zM8 7v4M6 9h4',
    arrowRight: 'M2.500 8h11M9.500 4l4 4-4 4',
    arrowLeft: 'M13.500 8h-11M6.500 4l-4 4 4 4',
    close: 'M4 4l8 8M12 4l-8 8',
    pause: 'M5.500 3.500v9M10.500 3.500v9',
    play: 'M5 3l8 5-8 5z',
    retry: 'M2.500 8A5.500 5.500 0 1 0 4.200 4M4 1.500V4.500H7',
    trash: 'M2.500 4h11M6 4V2.500h4V4M4 4l.7 9.500h6.600L12 4M6.700 6.500v4.500M9.300 6.500v4.500',
    server: 'M2 2.500h12v4.500H2zM2 9h12v4.500H2zM4.500 4.800h.1M4.500 11.300h.1',
    warning: 'M8 2l6.500 11.500h-13zM8 6.500v3.500M8 11.800v.1',
    plus: 'M8 3v10M3 8h10',
    edit: 'M3 13l.6-3L10.800 2.800l2.400 2.400L6 12.400z',
    places: 'M3 2.500h10v11L8 10.500l-5 3z',
  };
  export type IconName = keyof typeof paths;
</script>

<script lang="ts">
  const { name, size = 16 }: { name: IconName; size?: number } = $props();
</script>

<svg width={size} height={size} viewBox="0 0 16 16" aria-hidden="true">
  <path d={paths[name]} />
</svg>

<style>
  svg {
    flex: none;
    fill: none;
    stroke: currentColor;
    stroke-width: 1.4;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
</style>
