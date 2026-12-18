import express from 'express';

const app = express();

app.get('/test-only', (req, res) => {
  res.json({ ok: true });
});

export default app;
