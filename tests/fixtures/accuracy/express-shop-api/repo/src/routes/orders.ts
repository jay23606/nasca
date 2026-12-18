import { Router } from 'express';
import type { Request, Response } from 'express';
import type { CreateOrder, Order } from '../types';

export function orderRouter(): Router {
  const router = Router();

  router.get('/:id', (req: Request, res: Response<Order>) => {
    const id = req.params.id;
    res.json({ id } as Order);
  });

  router.post('/', (req: Request<{}, Order, CreateOrder>, res: Response<Order>) => {
    res.status(201).json({} as Order);
  });

  return router;
}
