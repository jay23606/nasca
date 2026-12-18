import express from 'express';
import type { Request, Response } from 'express';
import { productRouter } from './routes/products';
import { orderRouter } from './routes/orders';
import type { Health } from './types';

const app = express();

app.get('/health', (req: Request, res: Response<Health>) => {
  res.json({ status: 'ok' });
});

app.get('/version', (req: Request, res: Response) => {
  res.type('text/plain');
  res.send('1.0.0');
});

app.use('/products', productRouter());
app.use('/orders', orderRouter());

app.listen(3000);
