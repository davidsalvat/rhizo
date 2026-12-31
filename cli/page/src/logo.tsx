/** `docs/logo/rhizo-logo.svg` in the page's colours. */
export function Logo() {
  return (
    <svg className="h-8 compact:h-6" viewBox="0 0 306 160" role="img" aria-label="rhizo">
      <path
        className="fill-text"
        d="M14.1 130H31.4V96.5C31.4 87.2 36.6 82.2 43.7 82.2C46.6 82.2 49.8 82.5 51.1 82.5V67.8C49.7 67.8 48 67.7 46 67.7C37.9 67.7 33.2 71.2 30.9 78.7H30.7V68.1H14.1Z M73.7 95.6C73.7 86 78.7 81.7 85.9 81.7C93.1 81.7 97.2 86.1 97.2 94.4V130H114.5V91.3C114.5 75.6 106 66.8 92.8 66.8C84.1 66.8 77.9 70.6 73.7 77.4V42.7H56.5V130H73.7Z M124.3 130H141.6V68.1H124.3ZM132.9 60.3C138.6 60.3 142.8 56.4 142.8 51.1C142.8 45.9 138.6 41.9 132.9 41.9C127.2 41.9 123.1 45.9 123.1 51.1C123.1 56.4 127.2 60.3 132.9 60.3Z M150.9 130H202.4V116.3H171.9V116.2L202 80.4V68.1H150.9V81.8H181.6V82L150.9 118.4Z"
      />
      <circle
        className="fill-none stroke-accent"
        cx="240.4"
        cy="99.1"
        r="24.2"
        strokeWidth="17.3"
      />
      <circle className="fill-panel" cx="271.1" cy="73.3" r="19.2" />
      <circle className="fill-accent" cx="271.1" cy="73.3" r="13.1" />
    </svg>
  );
}
