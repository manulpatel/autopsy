import { describe, expect, it } from 'vitest';
import { nextStep } from './usePlayback';

describe('nextStep', () => {
  it('moves one bucket at the step speed', () => {
    expect(nextStep(3, 10, 350, 2000)).toEqual({ next: 4, delay: 350 });
  });

  it('pauses at the last bucket, then starts again from the first', () => {
    expect(nextStep(9, 10, 350, 2000)).toEqual({ next: 0, delay: 2000 });
  });

  it('treats an index past the end as the end', () => {
    expect(nextStep(15, 10, 350, 2000)).toEqual({ next: 0, delay: 2000 });
  });

  it('does not move with a single bucket', () => {
    expect(nextStep(0, 1, 350, 2000)).toEqual({ next: 0, delay: 350 });
  });
});
