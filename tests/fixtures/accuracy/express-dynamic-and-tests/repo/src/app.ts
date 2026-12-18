import express from 'express';
import type { Request, Response } from 'express';

const app = express();

app.get('/items', (req: Request, res: Response) => {
  res.json([]);
});

// The concrete path is only known at runtime: a template literal with an
// interpolated segment. Static discovery cannot know the URL.
const itemId = process.env.ITEM_ID ?? '1';
app.get(`/items/${itemId}`, (req: Request, res: Response) => {
  res.json({});
});

export default app;
